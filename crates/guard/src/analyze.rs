//! Walks parsed commands, tracks `cd` and variables, and applies the rules.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::git::{GitProbe, GitView};
use crate::lex::{parse, substs_in_text, Cmd, Lang, Node, Part, RedirKind, Word};
use crate::paths::{
    classify, is_scratch_name, protected, resolve, sensitive_name, APath, Class, Places, Root,
    Style,
};
use crate::{Context, Shell};

const MAX_DEPTH: usize = 12;
const MAX_LEN: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    Allow,
    Ask,
    Deny,
}

pub(crate) struct Acc {
    pub level: Level,
    pub rule: &'static str,
    pub reason: String,
}

impl Acc {
    fn new() -> Self {
        Acc {
            level: Level::Allow,
            rule: "",
            reason: String::new(),
        }
    }

    fn add(&mut self, level: Level, rule: &'static str, reason: String) {
        if level > self.level {
            self.level = level;
            self.rule = rule;
            self.reason = reason;
        }
    }

    fn ask(&mut self, rule: &'static str, reason: String) {
        self.add(Level::Ask, rule, reason);
    }

    fn deny(&mut self, rule: &'static str, reason: String) {
        self.add(Level::Deny, rule, reason);
    }
}

#[derive(Clone, Debug)]
pub(crate) struct State {
    cwd: Option<APath>,
    stack: Vec<Option<APath>>,
    /// Variables set earlier in the same command line. `None` = set to something unknown.
    vars: HashMap<String, Option<String>>,
    /// An earlier step wrote files (so a "clean" tree may be dirty by now).
    wrote: bool,
    /// PowerShell: what the last Get-ChildItem listed, for `$_` targets in ForEach blocks.
    ps_items: Option<PsItems>,
}

#[derive(Clone, Debug)]
struct PsItems {
    sources: Vec<Word>,
    recurse: bool,
    filters: Vec<String>,
}

pub(crate) struct Env<'a> {
    ctx: &'a Context<'a>,
    git: &'a dyn GitProbe,
    cache: RefCell<Vec<(String, GitView)>>,
    places: Places,
    win: bool,
}

fn looks_windows(s: &str) -> bool {
    let c: Vec<char> = s.chars().take(3).collect();
    (c.len() >= 2 && c[0].is_ascii_alphabetic() && c[1] == ':') || s.starts_with("\\\\")
}

fn short(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() > 60 {
        let t: String = s.chars().take(57).collect();
        format!("{}...", t)
    } else {
        s.to_string()
    }
}

fn lit(w: &Word) -> String {
    w.literal().unwrap_or_else(|| w.text())
}

/// Normalized command name: basename, no .exe, lower case.
fn base_name(s: &str) -> String {
    let b = s.rsplit(['/', '\\']).next().unwrap_or(s);
    let lower = b.to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".com"] {
        if let Some(x) = lower.strip_suffix(ext) {
            if !x.is_empty() {
                return x.to_string();
            }
        }
    }
    lower
}

fn is_device(path: &str) -> bool {
    let p = path.trim();
    let low = p.to_ascii_lowercase();
    if low.starts_with(r"\\.\physicaldrive") || low.starts_with("//./physicaldrive") {
        return true;
    }
    if (low.starts_with(r"\\.\") || low.starts_with("//./")) && low.len() >= 6 && low.ends_with(':')
    {
        return true;
    }
    let rest = match p.strip_prefix("/dev/") {
        Some(r) => r,
        None => return false,
    };
    let disk_prefixes = [
        "sd", "hd", "vd", "xvd", "nvme", "mmcblk", "disk", "rdisk", "md", "dm-", "mapper/", "loop",
        "nbd", "zd", "bcache", "sr", "fd0",
    ];
    if rest.contains('/') && !rest.starts_with("mapper/") && !rest.starts_with("disk/") {
        return false;
    }
    disk_prefixes.iter().any(|d| rest.starts_with(d))
        && !rest.starts_with("shm")
        && !rest.starts_with("fd/")
}

const DOWNLOADERS: &[&str] = &[
    "curl",
    "wget",
    "fetch",
    "http",
    "https",
    "aria2c",
    "iwr",
    "irm",
    "invoke-webrequest",
    "invoke-restmethod",
    "lwp-request",
    "lynx",
    "xh",
];

const INTERPRETER_SHELLS: &[&str] = &[
    "sh", "bash", "zsh", "dash", "ksh", "ash", "fish", "mksh", "yash",
];

const ARTIFACT_PATTERNS: &[&str] = &[
    "*.pyc",
    "*.pyo",
    "*.o",
    "*.class",
    ".DS_Store",
    "*.DS_Store",
    "Thumbs.db",
    "*.tmp",
    "*.swp",
    "*~",
    "*.orig",
    "*.rej",
    "__pycache__",
    "*.egg-info",
    "*.obj",
    ".coverage",
    "*.log.tmp",
];

fn is_artifact_pattern(p: &str) -> bool {
    ARTIFACT_PATTERNS.iter().any(|a| a.eq_ignore_ascii_case(p)) || is_scratch_name(p)
}

/// Parses `-x` style short flags into a set of chars (only for single-dash words).
fn short_flags(t: &str) -> Option<&str> {
    if t.starts_with('-') && !t.starts_with("--") && t.len() > 1 {
        Some(&t[1..])
    } else {
        None
    }
}

fn has_flag(words: &[Word], long: &[&str], short: char) -> bool {
    words.iter().any(|w| {
        let t = lit(w);
        long.iter()
            .any(|l| t == *l || t.starts_with(&format!("{}=", l)))
            || (short != '\0'
                && short_flags(&t)
                    .map(|f| f.chars().all(|c| c.is_ascii_alphanumeric()) && f.contains(short))
                    .unwrap_or(false))
    })
}

fn positionals(words: &[Word]) -> Vec<String> {
    words
        .iter()
        .map(lit)
        .filter(|t| !t.starts_with('-'))
        .collect()
}

fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf: u32 = 0;
    let mut bits = 0;
    for ch in s.chars() {
        let v = match ch {
            'A'..='Z' => ch as u32 - 'A' as u32,
            'a'..='z' => ch as u32 - 'a' as u32 + 26,
            '0'..='9' => ch as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            '=' => break,
            c if c.is_whitespace() => continue,
            _ => return None,
        };
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks(2)
        .map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)]))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Strips SQL comments and string literals, lower-cases, and returns the statements.
fn sql_statements(sql: &str) -> Vec<String> {
    let c: Vec<char> = sql.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch == '-' && c.get(i + 1) == Some(&'-') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '/' && c.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < c.len() && !(c[i] == '*' && c[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if ch == '\'' {
            i += 1;
            while i < c.len() {
                if c[i] == '\'' {
                    if c.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i += 1;
            out.push_str("''");
            continue;
        }
        out.push(ch.to_ascii_lowercase());
        i += 1;
    }
    out.split(';')
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .collect()
}

pub(crate) fn sql_hazard(sql: &str) -> Option<String> {
    for st in sql_statements(sql) {
        let s = st.trim_start_matches('(').trim();
        let words: Vec<&str> = s.split(' ').collect();
        match words.first().copied() {
            Some("drop") => {
                let obj = words.get(1).copied().unwrap_or("");
                if matches!(
                    obj,
                    "table"
                        | "database"
                        | "schema"
                        | "keyspace"
                        | "owned"
                        | "collection"
                        | "tablespace"
                ) {
                    return Some(format!("DROP {}", obj.to_ascii_uppercase()));
                }
            }
            Some("truncate") => return Some("TRUNCATE".into()),
            Some("delete") => {
                if !s.contains(" where ") {
                    return Some("DELETE without a WHERE clause".into());
                }
            }
            Some("update") => {
                if !s.contains(" where ") {
                    return Some("UPDATE without a WHERE clause".into());
                }
            }
            Some("alter") if words.get(1) == Some(&"table") && s.contains(" drop ") => {
                return Some("ALTER TABLE ... DROP".into());
            }
            _ => {}
        }
    }
    None
}

fn mongo_hazard(js: &str) -> Option<String> {
    let low: String = js
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if low.contains("dropdatabase(") {
        return Some("dropDatabase()".into());
    }
    if low.contains(".drop(") {
        return Some("drop()".into());
    }
    for pat in [
        "deletemany({})",
        "remove({})",
        "deletemany()",
        "dropallusers(",
    ] {
        if low.contains(pat) {
            return Some(format!(
                "{} on a whole collection",
                pat.trim_end_matches(['(', ')', '{', '}'])
            ));
        }
    }
    None
}

/// First string literal after `needle` in `code`.
fn first_string_after(code: &str, needle: &str) -> Option<Option<String>> {
    let low = code.to_ascii_lowercase();
    let pos = low.find(needle)?;
    let rest = &code[pos + needle.len()..];
    let rest = rest.trim_start();
    let q = rest.chars().next()?;
    if q == '\'' || q == '"' || q == '`' {
        let inner: String = rest[1..].chars().take_while(|c| *c != q).collect();
        Some(Some(inner))
    } else {
        Some(None)
    }
}

impl<'a> Env<'a> {
    pub(crate) fn new(ctx: &'a Context<'a>, git: &'a dyn GitProbe) -> Self {
        let cwd_s = ctx.cwd.to_string_lossy().to_string();
        let win = looks_windows(&cwd_s);
        let style = Style {
            backslash: win,
            windows: win,
            pwsh: false,
        };
        let workspace = resolve(&cwd_s, None, style);
        let (home, home_known) = match ctx
            .home
            .and_then(|h| resolve(&h.to_string_lossy(), None, style))
        {
            Some(h) => (h, true),
            None => (APath::unix(&["\u{1}home"]), false),
        };
        let mut temps: Vec<APath> = ctx
            .temp_dirs
            .iter()
            .filter_map(|t| resolve(&t.to_string_lossy(), None, style))
            .filter(|t| !t.comps.is_empty())
            .collect();
        for t in [
            "/tmp",
            "/var/tmp",
            "/private/tmp",
            "/dev/shm",
            "/var/folders",
            "/private/var/folders",
        ] {
            if let Some(p) = resolve(
                t,
                None,
                Style {
                    backslash: false,
                    windows: false,
                    pwsh: false,
                },
            ) {
                temps.push(p);
            }
        }
        if win {
            if home_known {
                temps.push(home.join_comps(&["AppData".into(), "Local".into(), "Temp".into()]));
            }
            for t in [r"C:\Windows\Temp", r"C:\Temp", r"C:\tmp"] {
                if let Some(p) = resolve(t, None, style) {
                    temps.push(p);
                }
            }
        }
        Env {
            ctx,
            git,
            cache: RefCell::new(Vec::new()),
            places: Places {
                home,
                home_known,
                temps,
                workspace: workspace.clone(),
            },
            win,
        }
    }

    pub(crate) fn run(&self, command: &str) -> Acc {
        let mut acc = Acc::new();
        if command.len() > MAX_LEN {
            acc.ask(
                "parse-limit",
                "The command is too long for the guard to check. Split it into smaller steps."
                    .into(),
            );
            return acc;
        }
        let lang = match self.ctx.shell {
            Shell::Bash => Lang::Bash,
            Shell::PowerShell => Lang::Pwsh,
        };
        let mut st = State {
            cwd: self.places.workspace.clone(),
            stack: Vec::new(),
            vars: HashMap::new(),
            wrote: false,
            ps_items: None,
        };
        self.analyze_src(command, lang, &mut st, &mut acc, 0);
        acc
    }

    fn style(&self, lang: Lang) -> Style {
        Style {
            backslash: lang != Lang::Bash || self.win,
            windows: self.win,
            pwsh: lang == Lang::Pwsh,
        }
    }

    fn temp_dir_str(&self) -> String {
        if let Some(t) = self.ctx.temp_dirs.first() {
            return t.to_string_lossy().to_string();
        }
        if self.win && self.places.home_known {
            return format!("{}\\AppData\\Local\\Temp", self.places.home.display());
        }
        "/tmp".into()
    }

    fn home_str(&self) -> String {
        self.places.home.display()
    }

    fn var_value(&self, name: &str, st: &State) -> Option<String> {
        if let Some(v) = st.vars.get(name) {
            return v.clone();
        }
        let up = name.to_ascii_uppercase();
        if let Some(v) = st.vars.get(&up) {
            return v.clone();
        }
        let home = self.home_str();
        match up.as_str() {
            "HOME" | "USERPROFILE" => Some(home),
            "TMPDIR" | "TEMP" | "TMP" => Some(self.temp_dir_str()),
            "PWD" => st.cwd.as_ref().map(|c| c.display()),
            "LOCALAPPDATA" if self.places.home_known => Some(format!("{}\\AppData\\Local", home)),
            "APPDATA" if self.places.home_known => Some(format!("{}\\AppData\\Roaming", home)),
            "SYSTEMROOT" | "WINDIR" => Some(r"C:\Windows".into()),
            "PROGRAMFILES" => Some(r"C:\Program Files".into()),
            "PROGRAMFILES(X86)" => Some(r"C:\Program Files (x86)".into()),
            "PROGRAMDATA" => Some(r"C:\ProgramData".into()),
            "SYSTEMDRIVE" => Some("C:".into()),
            "TRUE" => Some("True".into()),
            "FALSE" => Some("False".into()),
            _ => None,
        }
    }

    /// Expands a word to text. None if any part can't be known.
    fn expand(&self, w: &Word, lang: Lang, st: &State) -> Option<String> {
        let mut s = String::new();
        for p in &w.parts {
            match p {
                Part::Lit(t) => s.push_str(t),
                Part::Tilde(u) => {
                    if u.is_empty() {
                        s.push_str(&self.home_str());
                    } else if self.win {
                        s.push_str(&format!("C:\\Users\\{}", u));
                    } else {
                        s.push_str(&format!("/home/{}", u));
                    }
                }
                Part::Var(v) => s.push_str(&self.var_value(v, st)?),
                Part::Subst(code) => s.push_str(&self.eval_subst(code, lang, st)?),
            }
        }
        Some(s)
    }

    /// A few command substitutions whose output we can predict.
    fn eval_subst(&self, code: &str, lang: Lang, st: &State) -> Option<String> {
        let t = code.trim();
        let low = t.to_ascii_lowercase();
        let first = low.split_whitespace().next().unwrap_or("");
        if first == "mktemp" || low.starts_with("new-temporaryfile") {
            return Some(format!(
                "{}{}mktemp.guard",
                self.temp_dir_str(),
                if self.win { "\\" } else { "/" }
            ));
        }
        if low.contains("io.path]::gettemppath()") {
            return Some(self.temp_dir_str());
        }
        if matches!(
            first,
            "cygpath" | "wslpath" | "realpath" | "readlink" | "resolve-path" | "convert-path"
        ) {
            let nodes = parse(t, lang);
            if let Some(Node::Cmd(c)) = nodes.first() {
                if first == "readlink"
                    && !c
                        .words
                        .iter()
                        .any(|w| lit(w).starts_with("-f") || lit(w) == "-e" || lit(w) == "-m")
                {
                    return None;
                }
                let pos: Vec<&Word> = c.words[1..]
                    .iter()
                    .filter(|w| !lit(w).starts_with('-'))
                    .collect();
                if pos.len() == 1 {
                    return self.expand(pos[0], lang, st);
                }
            }
            return None;
        }
        if first == "pwd" || first == "get-location" {
            return st.cwd.as_ref().map(|c| c.display());
        }
        if first == "join-path" {
            let nodes = parse(t, lang);
            if let Some(Node::Cmd(c)) = nodes.first() {
                let mut pos = Vec::new();
                let mut i = 1;
                while i < c.words.len() {
                    let tx = lit(&c.words[i]).to_ascii_lowercase();
                    if tx == "-path" || tx == "-childpath" || tx == "-additionalchildpath" {
                        i += 1;
                        if let Some(w) = c.words.get(i) {
                            pos.push(w.clone());
                        }
                    } else if !tx.starts_with('-') {
                        pos.push(c.words[i].clone());
                    }
                    i += 1;
                }
                if pos.is_empty() {
                    return None;
                }
                let mut parts = Vec::new();
                for w in &pos {
                    parts.push(self.expand(w, lang, st)?);
                }
                return Some(parts.join("\\"));
            }
        }
        None
    }

    fn git_view(&self, dir: Option<&APath>) -> GitView {
        let dir = match dir {
            Some(d) => d.display(),
            None => {
                if self.ctx.check_git {
                    return GitView::Unknown;
                }
                return self.git.view(self.ctx.cwd);
            }
        };
        if let Some((_, v)) = self.cache.borrow().iter().find(|(d, _)| *d == dir) {
            return v.clone();
        }
        let v = self.git.view(std::path::Path::new(&dir));
        self.cache.borrow_mut().push((dir, v.clone()));
        v
    }

    fn resolve_word(&self, w: &Word, lang: Lang, st: &State) -> Target {
        let text = w.text();
        match self.expand(w, lang, st) {
            None => Target {
                text,
                path: None,
                rel_comps: None,
                dotdot: false,
                glob_last: false,
            },
            Some(s) => {
                let s = s.trim().to_string();
                let comps: Vec<String> = s
                    .split(|c| {
                        c == '/' || (c == '\\' && lang != Lang::Bash) || (c == '\\' && self.win)
                    })
                    .map(|x| x.to_string())
                    .collect();
                let dotdot = comps.iter().any(|c| c == "..");
                let glob_last = w.glob
                    && comps
                        .iter()
                        .rev()
                        .find(|c| !c.is_empty())
                        .map(|c| c.contains(['*', '?', '[']))
                        .unwrap_or(false);
                if s.is_empty() {
                    return Target {
                        text,
                        path: None,
                        rel_comps: None,
                        dotdot,
                        glob_last,
                    };
                }
                let path = resolve(&s, st.cwd.as_ref(), self.style(lang));
                Target {
                    text,
                    rel_comps: if path.is_none() { Some(comps) } else { None },
                    path,
                    dotdot,
                    glob_last,
                }
            }
        }
    }

    fn class_of(&self, t: &Target) -> Option<Class> {
        if let Some(p) = &t.path {
            return Some(classify(p, t.dotdot, t.glob_last, &self.places));
        }
        if let Some(comps) = &t.rel_comps {
            // Relative path with an unknown cwd: scratch by name only.
            if !t.dotdot && comps.iter().any(|c| is_scratch_name(c)) {
                return Some(Class::Scratch);
            }
        }
        None
    }

    // ---------------------------------------------------------------- walking

    fn analyze_src(&self, src: &str, lang: Lang, st: &mut State, acc: &mut Acc, depth: usize) {
        if depth > MAX_DEPTH {
            acc.ask(
                "parse-limit",
                "The command nests shells too deeply for the guard to check. Run the steps one at a time.".into(),
            );
            return;
        }
        if lang == Lang::Pwsh {
            self.pwsh_dotnet_delete(src, st, acc);
        }
        let nodes = parse(src, lang);
        self.analyze_nodes(&nodes, lang, st, acc, depth);
    }

    fn analyze_nodes(
        &self,
        nodes: &[Node],
        lang: Lang,
        st: &mut State,
        acc: &mut Acc,
        depth: usize,
    ) {
        let mut pipeline: Vec<Option<&Cmd>> = Vec::new();
        for node in nodes {
            match node {
                Node::Cmd(c) => {
                    if !c.pipe_in {
                        pipeline.clear();
                    }
                    self.analyze_cmd(c, &pipeline, lang, st, acc, depth);
                    if c.pipe_out {
                        pipeline.push(Some(c));
                    } else {
                        pipeline.clear();
                    }
                }
                Node::Sub {
                    nodes: inner,
                    pipe_in: _,
                    pipe_out,
                } => {
                    let mut s2 = st.clone();
                    self.analyze_nodes(inner, lang, &mut s2, acc, depth + 1);
                    st.wrote |= s2.wrote;
                    pipeline.clear();
                    if *pipe_out {
                        pipeline.push(None);
                    }
                }
            }
        }
    }

    fn analyze_cmd(
        &self,
        cmd: &Cmd,
        pipeline: &[Option<&Cmd>],
        lang: Lang,
        st: &mut State,
        acc: &mut Acc,
        depth: usize,
    ) {
        // Code inside substitutions runs too.
        let mut all_words: Vec<&Word> = cmd.words.iter().collect();
        all_words.extend(cmd.assigns.iter().map(|(_, w)| w));
        all_words.extend(cmd.redirs.iter().map(|r| &r.target));
        for w in &all_words {
            if w.ifs {
                acc.ask(
                    "obfuscation",
                    "Uses $IFS to hide spaces inside a command, a common way to slip past checks. Write the command out plainly.".into(),
                );
            }
            for code in w.substs() {
                let mut s2 = st.clone();
                self.analyze_src(code, lang, &mut s2, acc, depth + 1);
            }
        }
        for r in &cmd.redirs {
            if let Some((body, true)) = &r.body {
                for code in substs_in_text(body) {
                    let mut s2 = st.clone();
                    self.analyze_src(&code, Lang::Bash, &mut s2, acc, depth + 1);
                }
            }
            if matches!(r.kind, RedirKind::Out | RedirKind::Append) {
                if let Some(t) = self.expand(&r.target, lang, st) {
                    if is_device(&t) {
                        acc.deny(
                            "disk-wipe",
                            format!(
                                "Writes straight onto the disk device {}, destroying its contents. Write to a regular file instead.",
                                short(&t)
                            ),
                        );
                    }
                }
            }
        }

        if cmd.words.is_empty() {
            for (name, value) in &cmd.assigns {
                let v = self.expand(value, lang, st);
                st.vars.insert(name.clone(), v);
            }
            if self.cmd_writes(cmd, lang) {
                st.wrote = true;
            }
            return;
        }

        let git_other_tree = cmd
            .assigns
            .iter()
            .any(|(n, _)| n == "GIT_DIR" || n == "GIT_WORK_TREE");
        self.dispatch(
            &cmd.words,
            cmd,
            pipeline,
            lang,
            st,
            acc,
            depth,
            git_other_tree,
        );
        if self.cmd_writes(cmd, lang) {
            st.wrote = true;
        }
    }

    /// Strips wrappers (sudo, env, nice, ...) and applies the rule for the command.
    #[allow(clippy::too_many_arguments)]
    fn dispatch(
        &self,
        words: &[Word],
        cmd: &Cmd,
        pipeline: &[Option<&Cmd>],
        lang: Lang,
        st: &mut State,
        acc: &mut Acc,
        depth: usize,
        mut git_other_tree: bool,
    ) {
        let mut i = 0;
        let n = words.len();
        if lang == Lang::Pwsh && self.pwsh_assignment(words, st) {
            return;
        }
        if lang == Lang::Pwsh {
            // A quoted string, number, type literal or (expression) first is a value, not a command.
            let w0 = &words[0];
            let t0 = lit(w0);
            if w0.quoted
                || matches!(w0.parts.first(), Some(Part::Subst(_)))
                || t0.starts_with('[')
                || t0.starts_with(|c: char| c.is_ascii_digit())
                || t0.starts_with('@')
            {
                return;
            }
        }
        // Wrapper stripping.
        loop {
            if i >= n {
                return;
            }
            let name = self.cmd_name(&words[i], lang, st);
            let name = match name {
                Some(x) => x,
                None => break,
            };
            match name.as_str() {
                "sudo" | "doas" | "pkexec" | "run0" => {
                    i += 1;
                    while i < n {
                        let t = lit(&words[i]);
                        if t == "--" {
                            i += 1;
                            break;
                        }
                        if !t.starts_with('-') {
                            break;
                        }
                        let takes = matches!(
                            t.as_str(),
                            "-u" | "-g"
                                | "-C"
                                | "-D"
                                | "-h"
                                | "-p"
                                | "-r"
                                | "-t"
                                | "-U"
                                | "-T"
                                | "--user"
                                | "--group"
                        );
                        i += if takes { 2 } else { 1 };
                    }
                }
                "env" => {
                    i += 1;
                    while i < n {
                        let t = lit(&words[i]);
                        if t == "--" {
                            i += 1;
                            break;
                        }
                        if t.starts_with('-') {
                            if t == "-S" || t == "--split-string" {
                                if let Some(w) = words.get(i + 1) {
                                    let s = lit(w);
                                    let mut s2 = st.clone();
                                    self.analyze_src(&s, Lang::Bash, &mut s2, acc, depth + 1);
                                }
                                return;
                            }
                            let takes = matches!(t.as_str(), "-u" | "-C" | "--unset" | "--chdir");
                            i += if takes { 2 } else { 1 };
                            continue;
                        }
                        if t.contains('=') && !t.starts_with('=') {
                            let name = t.split('=').next().unwrap_or("");
                            if name == "GIT_DIR" || name == "GIT_WORK_TREE" {
                                git_other_tree = true;
                            }
                            i += 1;
                            continue;
                        }
                        break;
                    }
                }
                "nice" => {
                    i += 1;
                    if i < n && lit(&words[i]) == "-n" {
                        i += 2;
                    } else if i < n && lit(&words[i]).starts_with('-') {
                        i += 1;
                    }
                }
                "ionice" | "chrt" | "taskset" => {
                    i += 1;
                    while i < n && lit(&words[i]).starts_with('-') {
                        let t = lit(&words[i]);
                        i += if t.len() == 2 { 2 } else { 1 };
                    }
                    if name != "ionice" && i < n {
                        i += 1; // priority / mask
                    }
                }
                "nohup" | "builtin" | "unbuffer" | "chronic" | "caffeinate" | "noglob" => {
                    i += 1;
                }
                "time" => {
                    i += 1;
                    while i < n && lit(&words[i]).starts_with('-') {
                        i += 1;
                    }
                }
                "timeout" | "gtimeout" => {
                    i += 1;
                    while i < n {
                        let t = lit(&words[i]);
                        if t == "-s" || t == "-k" || t == "--signal" || t == "--kill-after" {
                            i += 2;
                        } else if t.starts_with('-') {
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    i += 1; // duration
                }
                "stdbuf" => {
                    i += 1;
                    while i < n && lit(&words[i]).starts_with('-') {
                        let t = lit(&words[i]);
                        i += if t.len() == 2 { 2 } else { 1 };
                    }
                }
                "command" => {
                    i += 1;
                    while i < n && lit(&words[i]).starts_with('-') {
                        let t = lit(&words[i]);
                        if t.contains('v') || t.contains('V') {
                            return; // lookup only
                        }
                        i += 1;
                    }
                }
                "exec" => {
                    i += 1;
                    while i < n && lit(&words[i]).starts_with('-') {
                        let t = lit(&words[i]);
                        i += if t == "-a" { 2 } else { 1 };
                    }
                }
                "watch" => {
                    i += 1;
                    while i < n && lit(&words[i]).starts_with('-') {
                        let t = lit(&words[i]);
                        i += if matches!(t.as_str(), "-n" | "--interval" | "-q" | "--equexit") {
                            2
                        } else {
                            1
                        };
                    }
                    let script: Vec<String> = words[i.min(n)..].iter().map(|w| w.text()).collect();
                    let mut s2 = st.clone();
                    self.analyze_src(&script.join(" "), Lang::Bash, &mut s2, acc, depth + 1);
                    return;
                }
                "npx" | "bunx" | "pnpx" => {
                    i += 1;
                    while i < n && lit(&words[i]).starts_with('-') {
                        let t = lit(&words[i]);
                        i += if t == "-p" || t == "--package" { 2 } else { 1 };
                    }
                }
                "pnpm" | "yarn" | "bun" | "npm" => {
                    let next = words.get(i + 1).map(lit).unwrap_or_default();
                    if matches!(next.as_str(), "exec" | "dlx" | "x") {
                        i += 2;
                        while i < n && lit(&words[i]).starts_with('-') {
                            i += 1;
                        }
                    } else if name != "npm" && is_tool_name(&next) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                "bundle" if words.get(i + 1).map(lit).as_deref() == Some("exec") => i += 2,
                "poetry" | "uv" | "pipenv" | "pdm" | "hatch" | "rye"
                    if words.get(i + 1).map(lit).as_deref() == Some("run") =>
                {
                    i += 2;
                    while i < n && lit(&words[i]).starts_with('-') {
                        i += 1;
                    }
                }
                "wsl" => {
                    i += 1;
                    while i < n {
                        let t = lit(&words[i]);
                        if t == "--" || t == "-e" || t == "--exec" {
                            i += 1;
                            break;
                        }
                        if matches!(
                            t.as_str(),
                            "-d" | "--distribution" | "-u" | "--user" | "--cd" | "--shell-type"
                        ) {
                            i += 2;
                            continue;
                        }
                        if t.starts_with('-') {
                            i += 1;
                            continue;
                        }
                        break;
                    }
                }
                "dotenv" | "op" | "doppler" | "infisical" => {
                    // tool [opts] -- cmd
                    match words[i..].iter().position(|w| lit(w) == "--") {
                        Some(p) => i += p + 1,
                        None => break,
                    }
                }
                _ => break,
            }
        }
        if i >= n {
            return;
        }
        let argv = &words[i..];
        let name = match self.cmd_name(&argv[0], lang, st) {
            Some(x) => x,
            None if lang == Lang::Pwsh => return,
            None => {
                // The command name itself is hidden in a variable or substitution.
                let destructive_args = argv[1..].iter().any(|w| {
                    let t = lit(w);
                    let tl = t.to_ascii_lowercase();
                    matches!(
                        tl.as_str(),
                        "-rf" | "-fr" | "-r" | "-R" | "--recursive" | "-recurse" | "-rf/"
                    ) || matches!(
                        self.class_of(&self.resolve_word(w, lang, st)),
                        Some(Class::Catastrophic(_))
                    )
                });
                // `$(echo ... | base64 -d)` or `$(curl ...)` as the command: the decoded or
                // downloaded text runs as a command.
                let hidden_code = argv[0]
                    .substs()
                    .any(|code| self.code_decodes(code, lang) || self.code_downloads(code, lang));
                if hidden_code {
                    acc.ask(
                        "obfuscation",
                        "Runs a command that is decoded or downloaded on the fly, so the guard can't see it. Decode it first and run the result as written.".into(),
                    );
                } else if destructive_args {
                    acc.ask(
                        "obfuscation",
                        format!(
                            "Runs a command whose name comes from {} with delete-style arguments, so the guard can't see what runs. Write the command name out.",
                            short(&argv[0].text())
                        ),
                    );
                }
                return;
            }
        };
        let args = &argv[1..];
        let in_pipe = cmd.pipe_in || cmd.pipe_out || cmd.background;

        if lang == Lang::Pwsh
            && matches!(
                name.as_str(),
                "get-childitem" | "gci" | "ls" | "dir" | "get-item" | "gi"
            )
        {
            let gp = parse_ps_params(args, GCI_VALUE_PARAMS);
            let mut sources: Vec<Word> = gp.values("path").into_iter().cloned().collect();
            sources.extend(gp.values("literalpath").into_iter().cloned());
            sources.extend(gp.positional.iter().map(|w| (*w).clone()));
            if sources.is_empty() {
                sources.push(Word::lit("."));
            }
            let mut filters: Vec<String> = gp.values("filter").iter().map(|w| lit(w)).collect();
            filters.extend(gp.values("include").iter().map(|w| lit(w)));
            st.ps_items = Some(PsItems {
                sources,
                recurse: gp.switch("recurse"),
                filters,
            });
        }
        match name.as_str() {
            // ---- directory changes
            "cd" | "chdir" | "pushd" | "popd" | "set-location" | "sl" | "push-location"
            | "pop-location" => {
                if !in_pipe {
                    self.do_cd(&name, args, lang, st);
                }
            }
            // ---- deletes
            "rm" if lang == Lang::Pwsh => self.remove_item(args, pipeline, lang, st, acc),
            "rm" => self.rm(args, lang, st, acc),
            "unlink" => {
                for w in args.iter().filter(|w| !lit(w).starts_with('-')) {
                    self.judge_delete(w, false, lang, st, acc);
                }
            }
            "rmdir" | "rd" | "del" | "erase" => {
                let cmd_style = lang == Lang::Cmd
                    || args.iter().any(|w| {
                        let t = lit(w);
                        t.len() == 2
                            && t.starts_with('/')
                            && t.chars().nth(1).map(|c| c.is_ascii_alphabetic()) == Some(true)
                    });
                if cmd_style {
                    self.cmd_delete(&name, args, lang, st, acc);
                } else if lang == Lang::Pwsh {
                    self.remove_item(args, pipeline, lang, st, acc);
                }
                // bash rmdir: empty folders only
            }
            "ri" | "remove-item" => self.remove_item(args, pipeline, lang, st, acc),
            "shred" | "srm" => self.shred(args, lang, st, acc),
            "rimraf" | "del-cli" | "premove" => {
                for w in args.iter().filter(|w| !lit(w).starts_with('-')) {
                    self.judge_delete(w, true, lang, st, acc);
                }
            }
            "find" => self.find(args, lang, st, acc),
            "xargs" | "parallel" => self.xargs(args, pipeline, lang, st, acc, depth),
            // ---- git
            "git" => self.git(args, lang, st, acc, git_other_tree),
            // ---- disks
            "dd" => {
                for w in args {
                    let t = lit(w);
                    if let Some(of) = t.strip_prefix("of=") {
                        if is_device(of) {
                            acc.deny(
                                "disk-wipe",
                                format!(
                                    "Writes raw data onto the disk {}, destroying everything on it. Write to an image file instead.",
                                    short(of)
                                ),
                            );
                        } else if of.starts_with('$') {
                            acc.ask(
                                "disk-wipe",
                                format!("dd writes raw data to {}, which the guard can't resolve. Use a literal output file.", short(of)),
                            );
                        }
                    }
                }
            }
            "mkfs" | "mke2fs" | "mkswap" | "mkdosfs" | "mkntfs" | "mkexfatfs" | "newfs" => {
                self.mkfs(&name, args, acc)
            }
            x if x.starts_with("mkfs.") || x.starts_with("newfs_") => self.mkfs(x, args, acc),
            "wipefs" | "sgdisk" | "sfdisk" | "parted" | "fdisk" | "gdisk" | "cfdisk"
            | "blkdiscard" | "cryptsetup" | "diskutil" | "format" | "diskpart"
            | "format-volume" | "clear-disk" | "remove-partition" | "initialize-disk" | "zpool"
            | "zfs" | "lvremove" | "vgremove" | "pvremove" => {
                self.disk(&name, args, cmd, pipeline, lang, acc)
            }
            // ---- permissions
            "chmod" | "chown" | "chgrp" => self.perms(&name, args, lang, st, acc),
            "crontab" => {
                if args.iter().any(|w| {
                    short_flags(&lit(w))
                        .map(|f| f.contains('r'))
                        .unwrap_or(false)
                }) {
                    acc.ask(
                        "crontab-remove",
                        "crontab -r removes every cron job for this user, with no backup. Save crontab -l first, or edit with crontab -e.".into(),
                    );
                }
            }
            "rsync" => self.rsync(args, lang, st, acc),
            // ---- shells and code runners
            s if INTERPRETER_SHELLS.contains(&s) => {
                self.shell(&name, args, cmd, pipeline, st, acc, depth)
            }
            "busybox" if args.first().map(lit).as_deref() == Some("sh") => {
                self.shell("sh", &args[1..], cmd, pipeline, st, acc, depth)
            }
            "pwsh" | "powershell" | "powershell_ise" => {
                self.pwsh(args, cmd, pipeline, st, acc, depth)
            }
            "cmd" => self.cmd_exe(args, st, acc, depth),
            "eval" => self.eval(args, lang, st, acc, depth),
            "source" | "." => {
                for w in args {
                    for code in w.substs() {
                        if self.code_downloads(code, lang) {
                            acc.ask(
                                "pipe-to-shell",
                                "Runs a script straight from the internet without saving it. Download it to a file, read it, then run it.".into(),
                            );
                        }
                    }
                }
            }
            "iex" | "invoke-expression" => self.iex(args, pipeline, lang, st, acc, depth),
            "python" | "python3" | "python2" | "py" | "pypy" | "pypy3" => {
                self.python(args, cmd, pipeline, lang, st, acc)
            }
            x if x.starts_with("python3.") => self.python(args, cmd, pipeline, lang, st, acc),
            "node" | "nodejs" | "deno" | "bun" => self.node(args, cmd, pipeline, lang, st, acc),
            "perl" | "ruby" | "php" => {
                if name == "php" && args.first().map(lit).as_deref() == Some("artisan") {
                    self.artisan(&args[1..], acc);
                } else if args.is_empty() || args.iter().all(|w| lit(w) == "-") {
                    self.stdin_interpreter(&name, pipeline, acc);
                }
            }
            // ---- databases
            "psql" | "mysql" | "mariadb" | "sqlite3" | "sqlite" | "duckdb"
            | "clickhouse-client" | "clickhouse" | "cockroach" | "sqlcmd" | "bq" | "snowsql"
            | "mongosh" | "mongo" | "redis-cli" | "valkey-cli" => {
                self.sql_client(&name, args, cmd, pipeline, acc)
            }
            "prisma" => self.prisma(args, cmd, pipeline, acc),
            "rails" | "rake" => {
                let bad = [
                    "db:drop",
                    "db:reset",
                    "db:purge",
                    "db:schema:load",
                    "db:structure:load",
                    "db:migrate:reset",
                    "db:truncate_all",
                    "db:drop:all",
                    "db:seed:replant",
                ];
                if let Some(t) = args.iter().map(lit).find(|t| {
                    bad.iter()
                        .any(|b| t == b || t.starts_with(&format!("{}:", b)))
                }) {
                    acc.ask(
                        "db-reset",
                        format!("{} {} wipes the database. Back it up first, or run it only against a database you can rebuild.", name, t),
                    );
                }
            }
            "dropdb" => {
                let db = positionals(args).last().cloned().unwrap_or_default();
                acc.ask(
                    "db-reset",
                    format!(
                        "dropdb deletes the database {}. Back it up first (pg_dump).",
                        short(&db)
                    ),
                );
            }
            "mysqladmin" => {
                if args
                    .iter()
                    .any(|w| matches!(lit(w).to_ascii_lowercase().as_str(), "drop" | "--force"))
                {
                    acc.ask(
                        "db-reset",
                        "mysqladmin drop deletes a whole database. Back it up first (mysqldump)."
                            .into(),
                    );
                }
            }
            "django-admin" => {
                if args
                    .iter()
                    .any(|w| matches!(lit(w).as_str(), "flush" | "reset_db"))
                {
                    acc.ask(
                        "db-reset",
                        "django-admin flush deletes all data in the database. Back it up first."
                            .into(),
                    );
                }
            }
            "supabase" => {
                let p = positionals(args);
                if p.len() >= 2 && p[0] == "db" && p[1] == "reset" {
                    acc.ask("db-reset", "supabase db reset drops and recreates the database. Use it only on a local database you can rebuild.".into());
                }
            }
            "sequelize" | "sequelize-cli" | "typeorm" | "knex" | "alembic" | "flask" | "mix"
            | "dotnet" | "drizzle-kit" => self.db_tools(&name, args, acc),
            // ---- infrastructure
            "kubectl" | "oc" | "k" | "microk8s.kubectl" => {
                self.kubectl(args, cmd, lang, st, acc, depth)
            }
            "helm" => {
                let p = positionals(args);
                if matches!(
                    p.first().map(|s| s.as_str()),
                    Some("uninstall" | "delete" | "del" | "un")
                ) && !has_flag(args, &["--dry-run", "--help"], 'h')
                {
                    acc.ask(
                        "infra-delete",
                        format!("helm {} removes the release {} and its resources. Check with helm status first.", p[0], p.get(1).cloned().unwrap_or_default()),
                    );
                }
            }
            "terraform" | "tofu" | "terragrunt" => {
                let p: Vec<String> = positionals(args)
                    .into_iter()
                    .filter(|x| x != "run-all")
                    .collect();
                let help = has_flag(args, &["-help", "--help"], '\0');
                let sub = p.first().map(|s| s.as_str()).unwrap_or("");
                if !help
                    && (sub == "destroy"
                        || (sub == "apply" && has_flag(args, &["-destroy", "--destroy"], '\0')))
                {
                    acc.ask(
                        "infra-delete",
                        format!("{} destroy deletes the real infrastructure this config manages. Run {} plan -destroy first and review it.", name, name),
                    );
                }
            }
            "pulumi" => {
                let p = positionals(args);
                let sub = p.first().map(|s| s.as_str()).unwrap_or("");
                if (sub == "destroy" || sub == "down")
                    && !has_flag(args, &["--preview-only", "--help"], '\0')
                    || (sub == "stack" && p.get(1).map(|s| s.as_str()) == Some("rm"))
                {
                    acc.ask("infra-delete", "pulumi destroy deletes the stack's real cloud resources. Run pulumi preview --destroy first.".into());
                }
            }
            "docker" | "podman" | "nerdctl" => self.docker(args, false, cmd, lang, st, acc, depth),
            "docker-compose" | "podman-compose" => {
                self.docker(args, true, cmd, lang, st, acc, depth)
            }
            "aws" => self.aws(args, acc),
            "gcloud" => {
                let p: Vec<String> = positionals(args);
                if !has_flag(args, &["--help"], '\0') {
                    if p.iter().any(|x| x == "delete") {
                        acc.ask(
                            "cloud-delete",
                            format!("gcloud {} deletes cloud resources. Check the name and project first.", short(&p.join(" "))),
                        );
                    } else if p.len() >= 2
                        && p[0] == "storage"
                        && p[1] == "rm"
                        && has_flag(args, &["--recursive"], 'r')
                    {
                        acc.ask("cloud-delete", "gcloud storage rm -r deletes every object under that path. List it first.".into());
                    }
                }
            }
            "gsutil" => {
                let mut j = 0;
                while j < args.len() && lit(&args[j]).starts_with('-') {
                    let t = lit(&args[j]);
                    j += if t == "-o" || t == "-h" { 2 } else { 1 };
                }
                let sub = args.get(j).map(lit).unwrap_or_default();
                let rest = if j < args.len() {
                    &args[(j + 1).min(args.len())..]
                } else {
                    &args[0..0]
                };
                if (sub == "rm"
                    && (has_flag(rest, &["--recursive"], 'r')
                        || has_flag(rest, &[], 'R')
                        || has_flag(rest, &[], 'a')))
                    || sub == "rb"
                    || (sub == "rsync" && has_flag(rest, &[], 'd'))
                {
                    acc.ask("cloud-delete", format!("gsutil {} deletes objects or buckets in Cloud Storage. List them first.", sub));
                }
            }
            "az" => {
                let p = positionals(args);
                if p.iter()
                    .any(|x| x == "delete" || x == "purge" || x == "delete-batch")
                    && !has_flag(args, &["--help"], 'h')
                {
                    acc.ask(
                        "cloud-delete",
                        format!(
                            "az {} deletes Azure resources. Check the name and subscription first.",
                            short(&p.join(" "))
                        ),
                    );
                }
            }
            "gh" => {
                let p = positionals(args);
                if p.len() >= 2 && p[0] == "repo" && p[1] == "delete" {
                    acc.ask("cloud-delete", "gh repo delete deletes the GitHub repository, its issues and pull requests. Archive it instead.".into());
                }
            }
            "heroku" => {
                if args.iter().any(|w| {
                    matches!(
                        lit(w).as_str(),
                        "apps:destroy" | "apps:delete" | "pg:reset" | "destroy"
                    )
                }) {
                    acc.ask(
                        "cloud-delete",
                        "This deletes a Heroku app or resets its database. Back it up first."
                            .into(),
                    );
                }
            }
            "fly" | "flyctl" => {
                let p = positionals(args);
                if p.iter().any(|x| x == "destroy")
                    || (p.first().map(|s| s.as_str()) == Some("volumes")
                        && p.iter().any(|x| x == "delete"))
                {
                    acc.ask(
                        "cloud-delete",
                        "This destroys a Fly.io app or volume and its data. Check the name first."
                            .into(),
                    );
                }
            }
            "vercel" | "netlify" | "doctl" | "firebase" => {
                let p = positionals(args);
                let bad = p.iter().any(|x| {
                    matches!(
                        x.as_str(),
                        "remove"
                            | "rm"
                            | "delete"
                            | "sites:delete"
                            | "firestore:delete"
                            | "database:remove"
                    )
                });
                if bad {
                    acc.ask(
                        "cloud-delete",
                        format!(
                            "{} {} deletes hosted resources. Check the name first.",
                            name,
                            short(&p.join(" "))
                        ),
                    );
                }
            }
            _ => {}
        }
    }

    /// `$x = value` in PowerShell: remember literal values (and Join-Path results).
    fn pwsh_assignment(&self, words: &[Word], st: &mut State) -> bool {
        let w0 = &words[0];
        let name = match w0.parts.first() {
            Some(Part::Var(v)) => v.clone(),
            _ => return false,
        };
        // `$x = ...`, `$x=...` (one word), `$x += ...`
        let (rest_start, inline): (usize, Option<Word>) = match w0.parts.get(1) {
            Some(Part::Lit(l)) if l.starts_with('=') || l.starts_with("+=") => {
                let mut v = w0.clone();
                v.parts.remove(0);
                if let Some(Part::Lit(l2)) = v.parts.first_mut() {
                    *l2 = l2
                        .trim_start_matches('+')
                        .trim_start_matches('=')
                        .to_string();
                }
                if matches!(v.parts.first(), Some(Part::Lit(l2)) if l2.is_empty()) {
                    v.parts.remove(0);
                }
                (1, if v.parts.is_empty() { None } else { Some(v) })
            }
            None => {
                let op = words.get(1).map(lit).unwrap_or_default();
                if !matches!(op.as_str(), "=" | "+=" | "-=" | "??=") {
                    return false;
                }
                (2, None)
            }
            _ => return false,
        };
        let mut value_words: Vec<Word> = Vec::new();
        if let Some(v) = inline {
            value_words.push(v);
        }
        value_words.extend(words[rest_start.min(words.len())..].iter().cloned());
        let value = if value_words.len() == 1 {
            self.expand(&value_words[0], Lang::Pwsh, st)
        } else if value_words
            .first()
            .map(|w| lit(w).eq_ignore_ascii_case("join-path"))
            .unwrap_or(false)
        {
            let text: Vec<String> = value_words
                .iter()
                .map(|w| {
                    if w.quoted {
                        format!("'{}'", w.text())
                    } else {
                        w.text()
                    }
                })
                .collect();
            self.eval_subst(&text.join(" "), Lang::Pwsh, st)
        } else {
            None
        };
        st.vars.insert(name, value);
        true
    }

    /// A single-file delete inside a folder the command explicitly `cd`'d into, when that
    /// folder is ordinary user space (under home, not a credential or system folder).
    fn in_user_cd(&self, t: &Target, st: &State) -> bool {
        let (p, cwd) = match (&t.path, &st.cwd) {
            (Some(p), Some(c)) => (p, c),
            _ => return false,
        };
        let ws = match &self.places.workspace {
            Some(w) => w,
            None => return false,
        };
        if cwd.equals(ws) || !p.strictly_under(cwd) || t.dotdot || !self.places.home_known {
            return false;
        }
        let home = &self.places.home;
        if !cwd.strictly_under(home) || protected(cwd, &self.places).is_some() {
            return false;
        }
        !p.comps[home.comps.len()..]
            .iter()
            .any(|c| sensitive_name(c))
    }

    fn cmd_name(&self, w: &Word, lang: Lang, st: &State) -> Option<String> {
        let t = match w.literal() {
            Some(t) => t,
            None => {
                // `X=rm; $X -rf /`: resolve variables set in the same command.
                let only_vars = w
                    .parts
                    .iter()
                    .all(|p| matches!(p, Part::Lit(_) | Part::Var(_)));
                if !only_vars {
                    return None;
                }
                let mut s = String::new();
                for p in &w.parts {
                    match p {
                        Part::Lit(t) => s.push_str(t),
                        Part::Var(v) => s.push_str(st.vars.get(v)?.as_ref()?),
                        _ => return None,
                    }
                }
                s
            }
        };
        if t.is_empty() {
            return None;
        }
        let _ = lang;
        Some(base_name(&t))
    }

    fn do_cd(&self, name: &str, args: &[Word], lang: Lang, st: &mut State) {
        if name == "popd" || name == "pop-location" {
            st.cwd = st.stack.pop().unwrap_or(None);
            return;
        }
        let target = args.iter().find(|w| {
            let t = lit(w);
            !(t.starts_with('-') && t.len() > 1) || w.quoted
        });
        let new = match target {
            None => {
                if lang == Lang::Bash {
                    Some(self.places.home.clone())
                } else {
                    st.cwd.clone()
                }
            }
            Some(w) => {
                if lit(w) == "-" {
                    None
                } else {
                    self.resolve_word(w, lang, st).path
                }
            }
        };
        if name == "pushd" || name == "push-location" {
            st.stack.push(st.cwd.clone());
        }
        st.cwd = new;
    }

    // ---------------------------------------------------------------- deletes

    fn judge_delete(&self, w: &Word, recursive: bool, lang: Lang, st: &State, acc: &mut Acc) {
        let t = self.resolve_word(w, lang, st);
        let disp = short(&t.text);
        if recursive && w.unbalanced && !matches!(self.class_of(&t), Some(Class::Catastrophic(_))) {
            acc.ask(
                "rm-unknown-target",
                format!(
                    "Deletes {} recursively, but the path has an unbalanced quote (often a trailing backslash before a quote), which Windows tools can read as a much larger path. Remove the trailing backslash.",
                    disp
                ),
            );
            return;
        }
        match self.class_of(&t) {
            None => {
                if recursive {
                    let reason = match w.parts.first() {
                        Some(Part::Var(v)) if matches!(w.parts.get(1), Some(Part::Lit(l)) if l.starts_with('/')) => format!(
                            "Deletes {} recursively; if ${} is empty that becomes a path from the root. Check the variable is set, or use a literal path.",
                            disp, v
                        ),
                        _ => format!(
                            "Deletes {} recursively, and the guard can't tell where that points. Use a literal path.",
                            disp
                        ),
                    };
                    acc.ask("rm-unknown-target", reason);
                }
            }
            Some(Class::Catastrophic(what)) => {
                if recursive {
                    acc.deny(
                        "rm-catastrophic",
                        format!(
                            "Deletes {} recursively ({}). Name the exact folder you mean.",
                            what, disp
                        ),
                    );
                } else if t.glob_last {
                    acc.ask(
                        "rm-outside",
                        format!(
                            "Deletes every file in {} ({}). Name the files you mean.",
                            what, disp
                        ),
                    );
                }
            }
            Some(Class::TempRoot) => {
                if recursive {
                    acc.ask(
                        "rm-recursive",
                        format!(
                            "Deletes the whole temp folder {}, which other programs are using. Delete the folder inside it you mean.",
                            disp
                        ),
                    );
                }
            }
            Some(Class::Scratch) | Some(Class::Harmless) => {}
            Some(Class::Workspace) => {
                if recursive {
                    acc.ask(
                        "rm-recursive",
                        format!(
                            "Deletes the whole working directory ({}), not just build output. Delete the specific folders you mean.",
                            disp
                        ),
                    );
                }
            }
            Some(Class::Inside) => {
                if recursive {
                    let is_git = t
                        .path
                        .as_ref()
                        .and_then(|p| p.last())
                        .map(|l| l == ".git")
                        .unwrap_or(false);
                    let reason = if is_git {
                        format!("Deletes {} recursively, which holds the repository's entire history. Keep it, or back it up first.", disp)
                    } else {
                        format!(
                            "Deletes {} recursively, which is not a scratch folder. Delete specific files, or move it to the trash.",
                            disp
                        )
                    };
                    acc.ask("rm-recursive", reason);
                }
            }
            Some(Class::Outside) => {
                if recursive {
                    acc.ask(
                        "rm-recursive",
                        format!(
                            "Deletes {} recursively, outside the working directory. Delete specific files, or move it to the trash.",
                            disp
                        ),
                    );
                } else if !self.in_user_cd(&t, st) {
                    acc.ask(
                        "rm-outside",
                        format!(
                            "Deletes {}, which is outside the working directory. Check the path, or move it to the trash.",
                            disp
                        ),
                    );
                }
            }
        }
    }

    fn rm(&self, args: &[Word], lang: Lang, st: &State, acc: &mut Acc) {
        let mut recursive = false;
        let mut ops: Vec<&Word> = Vec::new();
        let mut end = false;
        for w in args {
            let t = lit(w);
            if !end && t == "--" {
                end = true;
                continue;
            }
            if !end && t.starts_with('-') && t.len() > 1 && w.literal().is_some() {
                if let Some(long) = t.strip_prefix("--") {
                    if long == "recursive" {
                        recursive = true;
                    }
                } else if t[1..].contains(['r', 'R']) {
                    recursive = true;
                }
                continue;
            }
            ops.push(w);
        }
        for w in ops {
            self.judge_delete(w, recursive, lang, st, acc);
        }
    }

    fn shred(&self, args: &[Word], lang: Lang, st: &State, acc: &mut Acc) {
        let mut j = 0;
        while j < args.len() {
            let t = lit(&args[j]);
            if t == "-n"
                || t == "-s"
                || t == "--iterations"
                || t == "--size"
                || t == "--random-source"
            {
                j += 2;
                continue;
            }
            if t.starts_with('-') {
                j += 1;
                continue;
            }
            if is_device(&t) {
                acc.deny(
                    "disk-wipe",
                    format!("Overwrites the disk {} so nothing on it can be recovered. Point it at a file instead.", short(&t)),
                );
            } else {
                let tg = self.resolve_word(&args[j], lang, st);
                if !matches!(self.class_of(&tg), Some(Class::Scratch | Class::Harmless)) {
                    acc.ask(
                        "rm-outside",
                        format!("Overwrites {} so it can never be recovered. Delete it normally, or move it to the trash.", short(&tg.text)),
                    );
                }
            }
            j += 1;
        }
    }

    fn cmd_delete(&self, name: &str, args: &[Word], lang: Lang, st: &State, acc: &mut Acc) {
        let mut recursive = false;
        let mut ops = Vec::new();
        for w in args {
            let t = lit(w);
            let tl = t.to_ascii_lowercase();
            if tl.starts_with('/') && tl.len() <= 3 && !tl[1..].contains('/') {
                if tl == "/s" {
                    recursive = true;
                }
                continue;
            }
            if (tl.starts_with('-') && lang == Lang::Pwsh) && tl.len() > 1 {
                if "recurse".starts_with(tl.trim_start_matches('-')) {
                    recursive = true;
                }
                continue;
            }
            ops.push(w);
        }
        let is_rd = name == "rd" || name == "rmdir";
        if is_rd && !recursive {
            return; // removes empty folders only
        }
        for w in ops {
            self.judge_delete(w, recursive, lang, st, acc);
        }
    }

    fn remove_item(
        &self,
        args: &[Word],
        pipeline: &[Option<&Cmd>],
        lang: Lang,
        st: &State,
        acc: &mut Acc,
    ) {
        let p = parse_ps_params(args, REMOVE_ITEM_VALUE_PARAMS);
        if p.switch("whatif") {
            return;
        }
        let recurse = p.switch("recurse");
        let mut paths: Vec<&Word> = p.values("path");
        paths.extend(p.values("literalpath"));
        paths.extend(p.positional.iter());
        if !paths.is_empty() {
            for w in paths {
                let is_item =
                    matches!(w.parts.first(), Some(Part::Var(v)) if v == "_" || v == "psitem");
                match (&st.ps_items, is_item) {
                    (Some(items), true) => {
                        if !items.filters.is_empty()
                            && items.filters.iter().all(|f| is_artifact_pattern(f))
                        {
                            continue;
                        }
                        for src in &items.sources {
                            self.judge_delete(src, recurse || items.recurse, lang, st, acc);
                        }
                    }
                    _ => self.judge_delete(w, recurse, lang, st, acc),
                }
            }
            return;
        }
        // Paths come from the pipeline.
        let producer = match pipeline.last() {
            Some(x) => x,
            None => return,
        };
        let prod = match producer {
            Some(c) => c,
            None => {
                acc.ask(
                    "rm-unknown-target",
                    "Deletes paths produced by the previous command, which the guard can't see. List the paths explicitly.".into(),
                );
                return;
            }
        };
        let pname = prod
            .words
            .first()
            .map(|w| base_name(&lit(w)))
            .unwrap_or_default();
        if !matches!(
            pname.as_str(),
            "get-childitem" | "gci" | "ls" | "dir" | "get-item" | "gi"
        ) {
            acc.ask(
                "rm-unknown-target",
                format!("Deletes paths produced by {}, which the guard can't see. List the paths explicitly.", pname),
            );
            return;
        }
        let gp = parse_ps_params(&prod.words[1..], GCI_VALUE_PARAMS);
        let rec = recurse || gp.switch("recurse");
        let mut filters: Vec<String> = gp.values("filter").iter().map(|w| lit(w)).collect();
        filters.extend(gp.values("include").iter().map(|w| lit(w)));
        if !filters.is_empty() && filters.iter().all(|f| is_artifact_pattern(f)) {
            return;
        }
        let mut src: Vec<&Word> = gp.values("path");
        src.extend(gp.values("literalpath"));
        src.extend(gp.positional.iter());
        let dot = Word::lit(".");
        if src.is_empty() {
            src.push(&dot);
        }
        for w in src {
            self.judge_delete(w, rec, lang, st, acc);
        }
    }

    fn pwsh_dotnet_delete(&self, src: &str, st: &State, acc: &mut Acc) {
        let low = src.to_ascii_lowercase();
        for (needle, dir) in [("directory]::delete(", true), ("file]::delete(", false)] {
            let mut from = 0;
            while let Some(pos) = low[from..].find(needle) {
                let start = from + pos + needle.len();
                let rest = &src[start..];
                let end = rest.find(')').unwrap_or(rest.len());
                let args = &rest[..end];
                let recursive = dir && args.to_ascii_lowercase().contains("$true");
                match first_string_after(args, "") {
                    Some(Some(path)) => {
                        let w = Word::lit(&path);
                        self.judge_delete(&w, recursive, Lang::Pwsh, st, acc);
                    }
                    _ => {
                        if recursive {
                            acc.ask(
                                "rm-unknown-target",
                                "Deletes a folder recursively through .NET, and the guard can't tell which. Use a literal path.".into(),
                            );
                        }
                    }
                }
                from = start;
            }
        }
    }

    fn find(&self, args: &[Word], lang: Lang, st: &State, acc: &mut Acc) {
        let mut j = 0;
        while j < args.len() {
            let t = lit(&args[j]);
            if matches!(t.as_str(), "-H" | "-L" | "-P") || t.starts_with("-O") {
                j += 1;
            } else if t == "-D" {
                j += 2;
            } else {
                break;
            }
        }
        let mut roots: Vec<&Word> = Vec::new();
        while j < args.len() {
            let t = lit(&args[j]);
            if t.starts_with('-') || t == "(" || t == "!" || t == "," {
                break;
            }
            roots.push(&args[j]);
            j += 1;
        }
        let expr = &args[j.min(args.len())..];
        let mut delete = false;
        let mut names: Vec<String> = Vec::new();
        let mut empty = false;
        let mut narrowed = false;
        let mut k = 0;
        while k < expr.len() {
            let t = lit(&expr[k]);
            match t.as_str() {
                "-delete" => delete = true,
                "-empty" => empty = true,
                "-mtime" | "-mmin" | "-atime" | "-amin" | "-ctime" | "-cmin" | "-newer"
                | "-size" | "-user" | "-group" | "-perm" => {
                    narrowed = true;
                    k += 1;
                }
                "-name" | "-iname" | "-path" | "-ipath" | "-wholename" | "-regex" | "-iregex" => {
                    if let Some(w) = expr.get(k + 1) {
                        names.push(lit(w));
                    }
                    k += 1;
                }
                "-exec" | "-execdir" | "-ok" | "-okdir" => {
                    let inner: Vec<&Word> = expr[k + 1..]
                        .iter()
                        .take_while(|w| !matches!(lit(w).as_str(), ";" | "+"))
                        .collect();
                    let iname = inner
                        .first()
                        .map(|w| base_name(&lit(w)))
                        .unwrap_or_default();
                    if matches!(iname.as_str(), "rm" | "shred" | "unlink" | "srm") {
                        delete = true;
                    }
                    k += inner.len();
                }
                _ => {}
            }
            k += 1;
        }
        if !delete {
            return;
        }
        let dot = Word::lit(".");
        if roots.is_empty() {
            roots.push(&dot);
        }
        for r in roots {
            let tg = self.resolve_word(r, lang, st);
            let disp = short(&tg.text);
            match self.class_of(&tg) {
                Some(Class::Catastrophic(what)) => {
                    if names.is_empty() && !empty && !narrowed {
                        acc.deny(
                            "find-delete",
                            format!("Deletes everything find reaches under {} ({}). Narrow the search to the folder you mean.", what, disp),
                        );
                    } else {
                        acc.ask(
                            "find-delete",
                            format!("Deletes matching files anywhere under {}. Run the find without -delete first and check the list.", what),
                        );
                    }
                }
                Some(Class::Scratch | Class::Harmless | Class::TempRoot) => {}
                _ => {
                    if empty || (!names.is_empty() && names.iter().all(|n| is_artifact_pattern(n)))
                    {
                        continue;
                    }
                    acc.ask(
                        "find-delete",
                        format!(
                            "Deletes every file find matches under {}, which is not a scratch folder. Run the find without -delete first and check the list.",
                            disp
                        ),
                    );
                }
            }
        }
    }

    fn xargs(
        &self,
        args: &[Word],
        pipeline: &[Option<&Cmd>],
        lang: Lang,
        st: &mut State,
        acc: &mut Acc,
        depth: usize,
    ) {
        let mut j = 0;
        while j < args.len() {
            let t = lit(&args[j]);
            if !t.starts_with('-') {
                break;
            }
            let takes = matches!(
                t.as_str(),
                "-I" | "-L" | "-n" | "-P" | "-d" | "-E" | "-s" | "-a" | "-l" | "-j"
            );
            j += if takes { 2 } else { 1 };
        }
        if j >= args.len() {
            return;
        }
        let inner = &args[j..];
        let iname = base_name(&lit(&inner[0]));
        if matches!(
            iname.as_str(),
            "rm" | "shred" | "unlink" | "srm" | "remove-item" | "rimraf"
        ) {
            // Paths found by `find` that only match scratch names are fine, as long as every
            // other stage only filters lines (a `dirname` or `sed` could turn them into parents).
            let stage_name = |c: &Cmd| {
                c.words
                    .first()
                    .map(|w| base_name(&lit(w)))
                    .unwrap_or_default()
            };
            let pass_through = pipeline
                .iter()
                .flatten()
                .all(|c| match stage_name(c).as_str() {
                    "find" | "grep" | "egrep" | "fgrep" | "rg" | "sort" | "uniq" | "head"
                    | "tail" | "tee" | "cat" => true,
                    // Only the deleting xargs itself, not `xargs dirname` and the like.
                    "xargs" => c.words.iter().skip(1).any(|w| {
                        matches!(
                            base_name(&lit(w)).as_str(),
                            "rm" | "shred" | "unlink" | "srm" | "remove-item" | "rimraf"
                        )
                    }),
                    _ => false,
                });
            let scratch_find = pass_through
                && pipeline.iter().flatten().any(|c| {
                    c.words.first().map(|w| base_name(&lit(w))).as_deref() == Some("find") && {
                        let names: Vec<String> = c
                            .words
                            .windows(2)
                            .filter(|p| {
                                matches!(
                                    lit(&p[0]).as_str(),
                                    "-name" | "-iname" | "-path" | "-ipath"
                                )
                            })
                            .map(|p| lit(&p[1]))
                            .collect();
                        !names.is_empty() && names.iter().all(|n| is_artifact_pattern(n))
                    }
                });
            if scratch_find {
                return;
            }
            acc.ask(
                "xargs-rm",
                format!(
                    "Deletes paths read from the previous command ({} via xargs), which the guard can't see. Print the list first, then delete named paths.",
                    iname
                ),
            );
            return;
        }
        let fake = Cmd {
            words: inner.to_vec(),
            ..Default::default()
        };
        self.dispatch(inner, &fake, &[], lang, st, acc, depth + 1, false);
    }

    fn perms(&self, name: &str, args: &[Word], lang: Lang, st: &State, acc: &mut Acc) {
        let recursive = args.iter().any(|w| {
            let t = lit(w);
            t == "--recursive" || short_flags(&t).map(|f| f.contains('R')).unwrap_or(false)
        });
        if !recursive {
            return;
        }
        let ops: Vec<&Word> = args
            .iter()
            .filter(|w| !lit(w).starts_with('-') || lit(w).len() == 1)
            .collect();
        let has_ref = args.iter().any(|w| lit(w).starts_with("--reference"));
        let targets = if has_ref || ops.is_empty() {
            &ops[..]
        } else {
            &ops[1..]
        };
        for w in targets {
            let tg = self.resolve_word(w, lang, st);
            if let Some(Class::Catastrophic(what)) = self.class_of(&tg) {
                acc.ask(
                    "chmod-recursive-root",
                    format!(
                        "{} -R changes {} recursively, which can break the system or lock you out. Target the exact folder you mean.",
                        name, what
                    ),
                );
            }
        }
    }

    fn rsync(&self, args: &[Word], lang: Lang, st: &State, acc: &mut Acc) {
        let mut delete = false;
        let mut dry = false;
        let mut ops: Vec<&Word> = Vec::new();
        let mut j = 0;
        while j < args.len() {
            let t = lit(&args[j]);
            if t.starts_with("--delete") || t == "--del" || t == "--remove-source-files" {
                delete = true;
            } else if t == "--dry-run" {
                dry = true;
            } else if matches!(
                t.as_str(),
                "-e" | "--rsh"
                    | "--exclude"
                    | "--include"
                    | "--filter"
                    | "-f"
                    | "--files-from"
                    | "--exclude-from"
                    | "--chmod"
                    | "--chown"
                    | "-T"
                    | "--temp-dir"
                    | "--backup-dir"
                    | "--link-dest"
                    | "--port"
            ) {
                j += 1;
            } else if let Some(f) = short_flags(&t) {
                if f.contains('n') {
                    dry = true;
                }
            } else if !t.starts_with('-') {
                ops.push(&args[j]);
            }
            j += 1;
        }
        if !delete || dry {
            return;
        }
        let dest = match ops.last() {
            Some(d) => *d,
            None => return,
        };
        let dt = lit(dest);
        let remote = dt.contains(':') && !looks_windows(&dt);
        let safe = !remote
            && matches!(
                self.class_of(&self.resolve_word(dest, lang, st)),
                Some(Class::Scratch | Class::Harmless)
            );
        if !safe {
            acc.ask(
                "rsync-delete",
                format!(
                    "rsync --delete removes files in {} that aren't in the source. Run it with --dry-run first.",
                    short(&dt)
                ),
            );
        }
    }

    // ---------------------------------------------------------------- disks

    fn mkfs(&self, name: &str, args: &[Word], acc: &mut Acc) {
        let mut target = None;
        let mut j = 0;
        while j < args.len() {
            let t = lit(&args[j]);
            if matches!(
                t.as_str(),
                "-t" | "-L"
                    | "-b"
                    | "-c"
                    | "-O"
                    | "-E"
                    | "-T"
                    | "-n"
                    | "-m"
                    | "-I"
                    | "-i"
                    | "-N"
                    | "-U"
                    | "-F"
                    | "-s"
            ) {
                // -F alone is a flag for mke2fs; others take values. Peek: next looks like a value?
                if t == "-F" {
                    j += 1;
                    continue;
                }
                j += 2;
                continue;
            }
            if !t.starts_with('-') {
                target = Some(args[j].clone());
            }
            j += 1;
        }
        let w = match target {
            Some(w) => w,
            None => return,
        };
        let t = lit(&w);
        if t.starts_with("/dev/") || is_device(&t) {
            acc.deny(
                "disk-wipe",
                format!("{} formats {}, erasing everything on it. Double-check the device and run it yourself.", name, short(&t)),
            );
        } else if w.is_dynamic() {
            acc.ask("disk-wipe", format!("{} formats {}, which the guard can't resolve. Use a literal device or image path.", name, short(&t)));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn disk(
        &self,
        name: &str,
        args: &[Word],
        cmd: &Cmd,
        pipeline: &[Option<&Cmd>],
        lang: Lang,
        acc: &mut Acc,
    ) {
        let texts: Vec<String> = args.iter().map(lit).collect();
        let lower: Vec<String> = texts.iter().map(|t| t.to_ascii_lowercase()).collect();
        let devices: Vec<&String> = texts
            .iter()
            .filter(|t| t.starts_with("/dev/") || is_device(t))
            .collect();
        let dev = devices
            .first()
            .map(|s| short(s))
            .unwrap_or_else(|| "a disk".into());
        let deny = |acc: &mut Acc, what: String| {
            acc.deny(
                "disk-wipe",
                format!("{} Double-check the target and run it yourself.", what),
            );
        };
        let whatif = lower.iter().any(|t| t == "-whatif");
        match name {
            "wipefs" => {
                let all = texts.iter().any(|t| {
                    t == "--all"
                        || t.starts_with("--offset")
                        || short_flags(t)
                            .map(|f| f.contains('a') || f.contains('o'))
                            .unwrap_or(false)
                });
                if all {
                    if !devices.is_empty() || args.iter().any(|w| w.is_dynamic()) {
                        deny(
                            acc,
                            format!(
                                "wipefs erases the partition and filesystem signatures on {}.",
                                dev
                            ),
                        );
                    } else {
                        acc.ask("disk-wipe", "wipefs -a erases filesystem signatures, making the data unreadable. Check the target first.".into());
                    }
                }
            }
            "sgdisk" | "gdisk" => {
                let bad = texts.iter().any(|t| {
                    matches!(
                        t.as_str(),
                        "--zap-all"
                            | "-Z"
                            | "--zap"
                            | "-z"
                            | "--clear"
                            | "-o"
                            | "--delete"
                            | "-d"
                            | "--new"
                            | "-n"
                            | "--mbrtogpt"
                            | "-g"
                    ) || t.starts_with("--zap")
                        || t.starts_with("--delete=")
                        || t.starts_with("--new=")
                });
                if bad && name == "sgdisk" {
                    deny(
                        acc,
                        format!(
                            "sgdisk rewrites the partition table on {}, losing its partitions.",
                            dev
                        ),
                    );
                } else if name == "gdisk" && !devices.is_empty() && !texts.iter().any(|t| t == "-l")
                {
                    acc.ask(
                        "disk-wipe",
                        format!(
                            "gdisk edits the partition table on {}. Run it yourself.",
                            dev
                        ),
                    );
                }
            }
            "sfdisk" => {
                let read_only = texts.iter().any(|t| {
                    matches!(
                        t.as_str(),
                        "-l" | "--list"
                            | "-d"
                            | "--dump"
                            | "-V"
                            | "--verify"
                            | "-s"
                            | "--show-size"
                            | "-J"
                            | "--json"
                            | "--help"
                    )
                });
                if !read_only && !devices.is_empty() {
                    deny(
                        acc,
                        format!("sfdisk rewrites the partition table on {}.", dev),
                    );
                }
            }
            "parted" => {
                let bad = lower.iter().any(|t| {
                    matches!(
                        t.as_str(),
                        "mklabel" | "mktable" | "rm" | "mkpart" | "resizepart"
                    )
                });
                if bad {
                    deny(
                        acc,
                        format!(
                            "parted changes the partition table on {}, which can destroy its data.",
                            dev
                        ),
                    );
                }
            }
            "fdisk" | "cfdisk" => {
                let list = texts.iter().any(|t| t == "-l" || t == "--list");
                if !list && !devices.is_empty() {
                    let scripted = cmd.pipe_in
                        || cmd.redirs.iter().any(|r| {
                            matches!(
                                r.kind,
                                RedirKind::HereDoc | RedirKind::HereStr | RedirKind::In
                            )
                        });
                    if scripted {
                        deny(
                            acc,
                            format!(
                                "{} is being fed commands to rewrite the partition table on {}.",
                                name, dev
                            ),
                        );
                    } else {
                        acc.ask(
                            "disk-wipe",
                            format!(
                                "{} opens the partition editor on {}. Run it yourself.",
                                name, dev
                            ),
                        );
                    }
                }
            }
            "blkdiscard" => deny(
                acc,
                format!("blkdiscard discards every block on {}, erasing it.", dev),
            ),
            "cryptsetup" => {
                if lower.iter().any(|t| {
                    matches!(
                        t.as_str(),
                        "luksformat" | "erase" | "lukserase" | "reencrypt"
                    )
                }) {
                    deny(
                        acc,
                        format!(
                            "cryptsetup reformats or erases the encrypted volume on {}.",
                            dev
                        ),
                    );
                }
            }
            "diskutil" => {
                let bad = lower.iter().any(|t| {
                    matches!(
                        t.as_str(),
                        "erasedisk"
                            | "erasevolume"
                            | "partitiondisk"
                            | "zerodisk"
                            | "randomdisk"
                            | "secureerase"
                            | "reformat"
                            | "deletecontainer"
                            | "deletevolume"
                    )
                });
                if bad {
                    deny(acc, "diskutil erases or repartitions a disk.".into());
                }
            }
            "format" => {
                if let Some(d) = texts.iter().find(|t| {
                    let c: Vec<char> = t.chars().collect();
                    (c.len() == 2 || (c.len() == 3 && (c[2] == '\\' || c[2] == '/')))
                        && c[0].is_ascii_alphabetic()
                        && c[1] == ':'
                }) {
                    deny(acc, format!("format {} erases the whole drive.", d));
                }
            }
            "diskpart" => {
                let mut script = String::new();
                for r in &cmd.redirs {
                    if let Some((b, _)) = &r.body {
                        script.push_str(b);
                    }
                    if r.kind == RedirKind::HereStr {
                        script.push_str(&lit(&r.target));
                    }
                }
                if let Some(Some(p)) = pipeline.last() {
                    let pn = p
                        .words
                        .first()
                        .map(|w| base_name(&lit(w)))
                        .unwrap_or_default();
                    if pn == "echo" || pn == "printf" || pn == "write-output" {
                        for w in &p.words[1..] {
                            script.push_str(&lit(w));
                            script.push('\n');
                        }
                    }
                }
                let sl = script.to_ascii_lowercase();
                if ["clean", "delete", "format", "create partition"]
                    .iter()
                    .any(|k| sl.contains(k))
                {
                    deny(
                        acc,
                        "diskpart is being fed a script that cleans, deletes or formats a disk."
                            .into(),
                    );
                } else {
                    acc.ask("disk-wipe", "diskpart can wipe or repartition disks, and the guard can't see its script. Run it yourself.".into());
                }
            }
            "format-volume" | "clear-disk" | "remove-partition" => {
                if !whatif {
                    let what = match name {
                        "format-volume" => "Format-Volume erases the volume.",
                        "clear-disk" => "Clear-Disk erases the disk's partitions and data.",
                        _ => "Remove-Partition deletes a partition and its data.",
                    };
                    deny(acc, what.into());
                }
            }
            "initialize-disk" => {
                if !whatif {
                    acc.ask(
                        "disk-wipe",
                        "Initialize-Disk writes a new partition table to a disk. Run it yourself."
                            .into(),
                    );
                }
            }
            "zpool" | "zfs" => {
                if lower.first().map(|s| s == "destroy").unwrap_or(false) {
                    acc.ask("disk-wipe", format!("{} destroy deletes the pool or dataset and its data. Take a snapshot or backup first.", name));
                }
            }
            "lvremove" | "vgremove" | "pvremove" => {
                acc.ask(
                    "disk-wipe",
                    format!(
                        "{} removes LVM volumes and the data on them. Check the target first.",
                        name
                    ),
                );
            }
            _ => {}
        }
        let _ = lang;
    }

    // ---------------------------------------------------------------- shells

    fn code_downloads(&self, code: &str, lang: Lang) -> bool {
        let low = code.to_ascii_lowercase();
        if low.contains("downloadstring")
            || low.contains("net.webclient")
            || low.contains("downloaddata")
        {
            return true;
        }
        let nodes = parse(code, lang);
        let mut found = false;
        walk_cmds(&nodes, &mut |c| {
            if let Some(w) = c.words.first() {
                let n = base_name(&lit(w));
                let n = if n == "sudo" {
                    c.words
                        .get(1)
                        .map(|w| base_name(&lit(w)))
                        .unwrap_or_default()
                } else {
                    n
                };
                if DOWNLOADERS.contains(&n.as_str()) {
                    found = true;
                }
            }
        });
        found
    }

    fn is_decoder(c: &Cmd) -> bool {
        let n = c
            .words
            .first()
            .map(|w| base_name(&lit(w)))
            .unwrap_or_default();
        let args: Vec<String> = c.words.iter().skip(1).map(lit).collect();
        match n.as_str() {
            "base64" | "base32" | "basenc" => args.iter().any(|a| {
                a == "--decode"
                    || short_flags(a)
                        .map(|f| f.contains('d') || f.contains('D'))
                        .unwrap_or(false)
            }),
            "openssl" => args
                .iter()
                .any(|a| a == "-d" || a == "-base64" && args.iter().any(|b| b == "-d")),
            "xxd" => args
                .iter()
                .any(|a| short_flags(a).map(|f| f.contains('r')).unwrap_or(false)),
            "uudecode" | "gunzip" | "zcat" | "bunzip2" | "xz" | "unxz" | "rev" => true,
            "gzip" => args.iter().any(|a| a == "-d" || a == "--decompress"),
            _ => false,
        }
    }

    fn code_decodes(&self, code: &str, lang: Lang) -> bool {
        let low = code.to_ascii_lowercase();
        if low.contains("frombase64string") {
            return true;
        }
        let nodes = parse(code, lang);
        let mut found = false;
        walk_cmds(&nodes, &mut |c| {
            if Self::is_decoder(c) {
                found = true;
            }
        });
        found
    }

    /// Checks what a stdin-reading interpreter would be fed.
    fn stdin_interpreter(&self, name: &str, pipeline: &[Option<&Cmd>], acc: &mut Acc) -> bool {
        for c in pipeline.iter().flatten() {
            {
                let n = c
                    .words
                    .first()
                    .map(|w| base_name(&lit(w)))
                    .unwrap_or_default();
                let n = if n == "sudo" {
                    c.words
                        .get(1)
                        .map(|w| base_name(&lit(w)))
                        .unwrap_or_default()
                } else {
                    n
                };
                if DOWNLOADERS.contains(&n.as_str()) {
                    acc.ask(
                        "pipe-to-shell",
                        format!("Pipes a download straight into {}, running code you haven't seen. Save it to a file, read it, then run it.", name),
                    );
                    return true;
                }
                if Self::is_decoder(c) {
                    acc.ask(
                        "obfuscation",
                        format!("Decodes hidden text and runs it with {}. Decode it to a file and read it first.", name),
                    );
                    return true;
                }
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn shell(
        &self,
        name: &str,
        args: &[Word],
        cmd: &Cmd,
        pipeline: &[Option<&Cmd>],
        st: &State,
        acc: &mut Acc,
        depth: usize,
    ) {
        let mut j = 0;
        let mut script: Option<&Word> = None;
        let mut file: Option<&Word> = None;
        while j < args.len() {
            let t = lit(&args[j]);
            if t == "--" {
                file = args.get(j + 1);
                break;
            }
            if (t.starts_with('-') || t.starts_with('+')) && t.len() > 1 && !t.starts_with("--") {
                if t[1..].contains('c') {
                    script = args.get(j + 1);
                    break;
                }
                if t == "-o" || t == "+o" || t == "-O" || t == "+O" {
                    j += 2;
                    continue;
                }
                if t[1..].contains('s') {
                    // -s: the script comes from stdin; later words are its arguments.
                    break;
                }
                j += 1;
                continue;
            }
            if t.starts_with("--") {
                if t == "--init-file" || t == "--rcfile" {
                    j += 2;
                    continue;
                }
                j += 1;
                continue;
            }
            file = Some(&args[j]);
            break;
        }
        if let Some(w) = script {
            self.run_script_word(w, Lang::Bash, st, acc, depth);
            return;
        }
        if let Some(w) = file {
            for code in w.substs() {
                if self.code_downloads(code, Lang::Bash) {
                    acc.ask(
                        "pipe-to-shell",
                        format!("Runs a script straight from the internet with {}, without saving it. Download it, read it, then run it.", name),
                    );
                }
            }
            return;
        }
        // Reads its script from stdin.
        self.stdin_script(name, cmd, pipeline, Lang::Bash, st, acc, depth);
    }

    #[allow(clippy::too_many_arguments)]
    fn stdin_script(
        &self,
        name: &str,
        cmd: &Cmd,
        pipeline: &[Option<&Cmd>],
        lang: Lang,
        st: &State,
        acc: &mut Acc,
        depth: usize,
    ) {
        for r in &cmd.redirs {
            if let Some((body, _)) = &r.body {
                let mut s2 = st.clone();
                self.analyze_src(body, lang, &mut s2, acc, depth + 1);
            }
            if r.kind == RedirKind::HereStr {
                let mut s2 = st.clone();
                self.analyze_src(&lit(&r.target), lang, &mut s2, acc, depth + 1);
            }
        }
        if self.stdin_interpreter(name, pipeline, acc) {
            return;
        }
        if let Some(Some(p)) = pipeline.last() {
            let pn = p
                .words
                .first()
                .map(|w| base_name(&lit(w)))
                .unwrap_or_default();
            if pn == "echo" || pn == "printf" || pn == "write-output" {
                let text: Vec<String> = p.words[1..]
                    .iter()
                    .filter(|w| !(lit(w).starts_with('-') && pn == "echo"))
                    .map(|w| w.text())
                    .collect();
                let mut s2 = st.clone();
                self.analyze_src(
                    &text.join(" ").replace("\\n", "\n"),
                    lang,
                    &mut s2,
                    acc,
                    depth + 1,
                );
            }
        }
    }

    fn run_script_word(&self, w: &Word, lang: Lang, st: &State, acc: &mut Acc, depth: usize) {
        if let Some(t) = w.literal() {
            let mut s2 = st.clone();
            self.analyze_src(&t, lang, &mut s2, acc, depth + 1);
            return;
        }
        for code in w.substs() {
            if self.code_downloads(code, lang) {
                acc.ask(
                    "pipe-to-shell",
                    "Runs a script downloaded from the internet without showing it. Download it to a file, read it, then run it.".into(),
                );
                return;
            }
            if self.code_decodes(code, lang) {
                acc.ask(
                    "obfuscation",
                    "Runs decoded hidden text as a script. Decode it to a file and read it first."
                        .into(),
                );
                return;
            }
        }
        if w.parts.len() == 1 && matches!(w.parts[0], Part::Var(_)) {
            acc.ask(
                "eval-dynamic",
                format!("Runs shell code from the variable {}, which the guard can't see. Run the command directly.", w.text()),
            );
            return;
        }
        let mut s2 = st.clone();
        self.analyze_src(&w.text(), lang, &mut s2, acc, depth + 1);
    }

    fn pwsh(
        &self,
        args: &[Word],
        cmd: &Cmd,
        pipeline: &[Option<&Cmd>],
        st: &State,
        acc: &mut Acc,
        depth: usize,
    ) {
        let mut j = 0;
        while j < args.len() {
            let t = lit(&args[j]);
            let tl = t.to_ascii_lowercase();
            if let Some(p) = tl.strip_prefix('-').map(|p| p.trim_start_matches('-')) {
                if p.is_empty() {
                    j += 1;
                    continue;
                }
                let is_enc =
                    p == "e" || p == "ec" || (p.len() >= 2 && "encodedcommand".starts_with(p));
                if is_enc {
                    let payload = args.get(j + 1).map(lit).unwrap_or_default();
                    let decoded = decode_base64(&payload).map(|b| utf16le(&b));
                    if let Some(code) = decoded {
                        let mut a2 = Acc::new();
                        let mut s2 = st.clone();
                        self.analyze_src(&code, Lang::Pwsh, &mut s2, &mut a2, depth + 1);
                        if a2.level == Level::Deny {
                            acc.deny(a2.rule, a2.reason);
                            return;
                        }
                    }
                    acc.ask(
                        "encoded-command",
                        "Runs a base64-encoded PowerShell command, which hides what it does. Run the decoded command directly.".into(),
                    );
                    return;
                }
                if !p.is_empty() && "command".starts_with(p) {
                    let rest: Vec<String> = args[j + 1..].iter().map(|w| w.text()).collect();
                    let script = rest.join(" ");
                    if script.trim() == "-" {
                        self.stdin_script("PowerShell", cmd, pipeline, Lang::Pwsh, st, acc, depth);
                        return;
                    }
                    if args.len() == j + 2 {
                        self.run_script_word(&args[j + 1], Lang::Pwsh, st, acc, depth);
                    } else {
                        let mut s2 = st.clone();
                        self.analyze_src(&script, Lang::Pwsh, &mut s2, acc, depth + 1);
                    }
                    return;
                }
                if !p.is_empty() && "file".starts_with(p) {
                    return;
                }
                let takes = [
                    "executionpolicy",
                    "ep",
                    "ex",
                    "windowstyle",
                    "w",
                    "workingdirectory",
                    "wd",
                    "configurationname",
                    "outputformat",
                    "of",
                    "o",
                    "inputformat",
                    "if",
                    "in",
                    "settingsfile",
                    "version",
                    "v",
                    "psconsolefile",
                    "custompipename",
                ]
                .iter()
                .any(|x| *x == p || (p.len() >= 3 && x.starts_with(p)));
                j += if takes { 2 } else { 1 };
                continue;
            }
            if tl.ends_with(".ps1") {
                return;
            }
            let rest: Vec<String> = args[j..].iter().map(|w| w.text()).collect();
            let mut s2 = st.clone();
            self.analyze_src(&rest.join(" "), Lang::Pwsh, &mut s2, acc, depth + 1);
            return;
        }
        self.stdin_script("PowerShell", cmd, pipeline, Lang::Pwsh, st, acc, depth);
    }

    fn cmd_exe(&self, args: &[Word], st: &State, acc: &mut Acc, depth: usize) {
        let pos = args.iter().position(|w| {
            let t = lit(w).to_ascii_lowercase();
            t == "/c" || t == "/k" || t == "//c" || t == "//k" || t == "/r"
        });
        if let Some(p) = pos {
            // Re-quote words that had quotes. A quoted word ending in a backslash is mangled by
            // Windows argument parsing (`\"` becomes a literal quote), so leave its quote open:
            // the cmd lexer then marks the target as unreadable and deletes ask.
            let rest: Vec<String> = args[p + 1..]
                .iter()
                .map(|w| {
                    let t = w.text();
                    if args.len() > p + 2 && w.quoted && t.ends_with('\\') {
                        format!("\"{t}")
                    } else if w.quoted && (t.contains(' ') || t.contains('&') || t.contains('|')) {
                        format!("\"{t}\"")
                    } else {
                        t
                    }
                })
                .collect();
            let mut s = rest.join(" ");
            // cmd /c: a line starting with a quote loses its first and its last quote.
            if s.starts_with('"') {
                s.remove(0);
                if let Some(k) = s.rfind('"') {
                    s.remove(k);
                }
            }
            let mut s2 = st.clone();
            self.analyze_src(&s, Lang::Cmd, &mut s2, acc, depth + 1);
        }
    }

    fn eval(&self, args: &[Word], lang: Lang, st: &State, acc: &mut Acc, depth: usize) {
        let mut all_lit = true;
        for w in args {
            for p in &w.parts {
                match p {
                    Part::Subst(code) => {
                        all_lit = false;
                        if self.code_downloads(code, lang) {
                            acc.ask("pipe-to-shell", "Evaluates code downloaded from the internet. Download it to a file, read it, then run it.".into());
                            return;
                        }
                        if self.code_decodes(code, lang) {
                            acc.ask("obfuscation", "Evaluates decoded hidden text as shell code. Decode it to a file and read it first.".into());
                            return;
                        }
                    }
                    // A variable assigned earlier in this command is known text.
                    Part::Var(v)
                        if st
                            .vars
                            .get(v.as_str())
                            .map(|x| x.is_some())
                            .unwrap_or(false) => {}
                    Part::Var(v) => {
                        acc.ask(
                            "eval-dynamic",
                            format!("Evaluates shell code from the variable ${}, which the guard can't see. Run the command directly.", v),
                        );
                        return;
                    }
                    _ => {}
                }
            }
        }
        if all_lit {
            let text: Vec<String> = args
                .iter()
                .map(|w| self.expand(w, lang, st).unwrap_or_else(|| lit(w)))
                .collect();
            let mut s2 = st.clone();
            self.analyze_src(&text.join(" "), lang, &mut s2, acc, depth + 1);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn iex(
        &self,
        args: &[Word],
        pipeline: &[Option<&Cmd>],
        lang: Lang,
        st: &State,
        acc: &mut Acc,
        depth: usize,
    ) {
        if self.stdin_interpreter("Invoke-Expression", pipeline, acc) {
            return;
        }
        let args: Vec<&Word> = args
            .iter()
            .filter(|w| !lit(w).eq_ignore_ascii_case("-command"))
            .collect();
        if args.is_empty() {
            if !pipeline.is_empty() {
                acc.ask("eval-dynamic", "Runs code produced by the previous command as PowerShell. Run the command directly.".into());
            }
            return;
        }
        for w in &args {
            for p in &w.parts {
                match p {
                    Part::Subst(code) => {
                        if self.code_downloads(code, Lang::Pwsh) {
                            acc.ask("pipe-to-shell", "Runs a script downloaded from the internet with Invoke-Expression. Save it to a file, read it, then run it.".into());
                        } else {
                            acc.ask("eval-dynamic", "Runs computed text as PowerShell code with Invoke-Expression. Run the command directly.".into());
                        }
                        return;
                    }
                    Part::Var(v) => {
                        acc.ask(
                            "eval-dynamic",
                            format!("Runs PowerShell code from the variable ${}, which the guard can't see. Run the command directly.", v),
                        );
                        return;
                    }
                    _ => {}
                }
            }
        }
        let text: Vec<String> = args.iter().map(|w| lit(w)).collect();
        let mut s2 = st.clone();
        self.analyze_src(&text.join(" "), lang, &mut s2, acc, depth + 1);
    }

    fn python(
        &self,
        args: &[Word],
        cmd: &Cmd,
        pipeline: &[Option<&Cmd>],
        lang: Lang,
        st: &State,
        acc: &mut Acc,
    ) {
        let mut j = 0;
        while j < args.len() {
            let t = lit(&args[j]);
            if t == "-c" {
                if let Some(w) = args.get(j + 1) {
                    self.code_deletes(&lit(w), lang, st, acc);
                }
                return;
            }
            if t == "-m" {
                return;
            }
            if t == "-W" || t == "-X" {
                j += 2;
                continue;
            }
            if t == "-" {
                break;
            }
            if t.starts_with('-') {
                j += 1;
                continue;
            }
            if t.ends_with("manage.py") {
                let sub = args.get(j + 1).map(lit).unwrap_or_default();
                if matches!(sub.as_str(), "flush" | "reset_db" | "reset_schema") {
                    acc.ask("db-reset", format!("manage.py {} deletes all data in the database. Back it up first, or use a throwaway database.", sub));
                }
            }
            return;
        }
        for r in &cmd.redirs {
            if let Some((body, _)) = &r.body {
                self.code_deletes(body, lang, st, acc);
            }
        }
        self.stdin_interpreter("python", pipeline, acc);
    }

    fn node(
        &self,
        args: &[Word],
        cmd: &Cmd,
        pipeline: &[Option<&Cmd>],
        lang: Lang,
        st: &State,
        acc: &mut Acc,
    ) {
        let mut j = 0;
        while j < args.len() {
            let t = lit(&args[j]);
            if t == "-e" || t == "--eval" || t == "-p" || t == "--print" {
                if let Some(w) = args.get(j + 1) {
                    self.code_deletes(&lit(w), lang, st, acc);
                }
                return;
            }
            if t.starts_with('-') {
                j += 1;
                continue;
            }
            return;
        }
        let _ = cmd;
        if args.is_empty() {
            self.stdin_interpreter("node", pipeline, acc);
        }
    }

    /// Recursive deletes inside a one-liner (Python shutil.rmtree, Node fs.rmSync, ...).
    fn code_deletes(&self, code: &str, lang: Lang, st: &State, acc: &mut Acc) {
        let low = code.to_ascii_lowercase();
        let recursive_node = low.contains("recursive");
        for (needle, recursive) in [
            ("rmtree(", true),
            ("rmsync(", recursive_node),
            ("rmdirsync(", recursive_node),
            ("fs.rm(", recursive_node),
            ("rimraf(", true),
            ("remove_dir_all(", true),
            ("os.remove(", false),
            ("os.unlink(", false),
        ] {
            if let Some(found) = first_string_after(code, needle) {
                match found {
                    Some(path) => {
                        let w = Word::lit(&path);
                        self.judge_delete(&w, recursive, lang, st, acc);
                    }
                    None => {
                        if recursive {
                            acc.ask(
                                "rm-unknown-target",
                                "Deletes a folder recursively from inline code, and the guard can't tell which. Use a literal path.".into(),
                            );
                        }
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------------- databases

    fn sql_client(
        &self,
        name: &str,
        args: &[Word],
        cmd: &Cmd,
        pipeline: &[Option<&Cmd>],
        acc: &mut Acc,
    ) {
        let mut texts: Vec<String> = Vec::new();
        let mut mongo: Vec<String> = Vec::new();
        let get = |j: usize| args.get(j).map(lit).unwrap_or_default();
        let mut j = 0;
        let mut positional: Vec<String> = Vec::new();
        while j < args.len() {
            let t = lit(&args[j]);
            match name {
                "psql" => {
                    if t == "-c" || t == "--command" {
                        texts.push(get(j + 1));
                        j += 2;
                        continue;
                    }
                    if let Some(v) = t.strip_prefix("--command=") {
                        texts.push(v.into());
                    } else if t.starts_with("-c") && t.len() > 2 {
                        texts.push(t[2..].into());
                    } else if matches!(
                        t.as_str(),
                        "-d" | "-U"
                            | "-h"
                            | "-p"
                            | "-f"
                            | "-v"
                            | "-o"
                            | "-L"
                            | "-P"
                            | "-T"
                            | "-F"
                            | "-R"
                            | "--file"
                            | "--set"
                            | "--variable"
                    ) {
                        j += 2;
                        continue;
                    }
                }
                "mysql" | "mariadb" => {
                    if t == "-e" || t == "--execute" {
                        texts.push(get(j + 1));
                        j += 2;
                        continue;
                    }
                    if let Some(v) = t.strip_prefix("--execute=") {
                        texts.push(v.into());
                    } else if t.starts_with("-e") && t.len() > 2 {
                        texts.push(t[2..].into());
                    }
                }
                "sqlite3" | "sqlite" | "duckdb" => {
                    if t == "-cmd" || (name == "duckdb" && (t == "-c" || t == "-s")) {
                        texts.push(get(j + 1));
                        j += 2;
                        continue;
                    }
                    if matches!(
                        t.as_str(),
                        "-separator" | "-newline" | "-nullvalue" | "-init" | "-vfs" | "-maxsize"
                    ) {
                        j += 2;
                        continue;
                    }
                    if !t.starts_with('-') {
                        positional.push(t.clone());
                    }
                }
                "clickhouse-client" | "clickhouse" => {
                    if t == "-q" || t == "--query" {
                        texts.push(get(j + 1));
                        j += 2;
                        continue;
                    }
                    if let Some(v) = t.strip_prefix("--query=") {
                        texts.push(v.into());
                    }
                }
                "cockroach" | "snowsql" | "sqlcmd" => {
                    if matches!(t.as_str(), "-e" | "--execute" | "-q" | "--query" | "-Q") {
                        texts.push(get(j + 1));
                        j += 2;
                        continue;
                    }
                }
                "bq" => {
                    if !t.starts_with('-') && t != "query" {
                        texts.push(t.clone());
                    }
                }
                "mongosh" | "mongo" => {
                    if t == "--eval" {
                        mongo.push(get(j + 1));
                        j += 2;
                        continue;
                    }
                }
                "redis-cli" | "valkey-cli" => {
                    if matches!(
                        t.as_str(),
                        "-h" | "-p" | "-a" | "-n" | "-u" | "--user" | "--pass" | "-r" | "-i" | "-s"
                    ) {
                        j += 2;
                        continue;
                    }
                    if !t.starts_with('-') {
                        let up = t.to_ascii_uppercase();
                        if up == "FLUSHALL" || up == "FLUSHDB" {
                            acc.ask("sql-destructive", format!("redis-cli {} deletes every key. Back up with BGSAVE first, or delete specific keys.", up));
                        }
                        return;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        if matches!(name, "sqlite3" | "sqlite" | "duckdb") && positional.len() > 1 {
            texts.extend(positional[1..].iter().cloned());
        }
        // SQL fed on stdin.
        let mut stdin = Vec::new();
        for r in &cmd.redirs {
            if let Some((body, _)) = &r.body {
                stdin.push(body.clone());
            }
            if r.kind == RedirKind::HereStr {
                stdin.push(lit(&r.target));
            }
        }
        if let Some(Some(p)) = pipeline.last() {
            let pn = p
                .words
                .first()
                .map(|w| base_name(&lit(w)))
                .unwrap_or_default();
            if pn == "echo" || pn == "printf" || pn == "write-output" {
                stdin.push(
                    p.words[1..]
                        .iter()
                        .map(lit)
                        .collect::<Vec<_>>()
                        .join(" ")
                        .replace("\\n", "\n"),
                );
            }
        }
        if name == "mongosh" || name == "mongo" {
            mongo.extend(stdin);
            for js in mongo {
                if let Some(h) = mongo_hazard(&js) {
                    acc.ask("sql-destructive", format!("Runs {} through {}, which permanently deletes data. Back it up first (mongodump).", h, name));
                }
            }
            return;
        }
        texts.extend(stdin);
        for sql in texts {
            if let Some(h) = sql_hazard(&sql) {
                acc.ask(
                    "sql-destructive",
                    format!(
                        "Runs {} through {}, which permanently deletes data. Back up first, or run it in a transaction you can roll back.",
                        h, name
                    ),
                );
            }
        }
    }

    fn prisma(&self, args: &[Word], cmd: &Cmd, pipeline: &[Option<&Cmd>], acc: &mut Acc) {
        let p = positionals(args);
        let a = p.first().map(|s| s.as_str()).unwrap_or("");
        let b = p.get(1).map(|s| s.as_str()).unwrap_or("");
        if a == "migrate" && b == "reset" {
            acc.ask("db-reset", "prisma migrate reset drops the database and deletes all its data. Use it only on a dev database you can rebuild.".into());
        } else if a == "db"
            && b == "push"
            && has_flag(args, &["--force-reset", "--accept-data-loss"], '\0')
        {
            acc.ask("db-reset", "prisma db push --force-reset wipes the database to match the schema. Use it only on a dev database you can rebuild.".into());
        } else if a == "db" && b == "execute" && has_flag(args, &["--stdin"], '\0') {
            self.sql_client("prisma db execute", &[], cmd, pipeline, acc);
            // sql_client with an unknown name only reads stdin
        }
    }

    fn artisan(&self, args: &[Word], acc: &mut Acc) {
        if let Some(t) = args.iter().map(lit).find(|t| {
            matches!(
                t.as_str(),
                "migrate:fresh" | "migrate:reset" | "migrate:refresh" | "db:wipe"
            )
        }) {
            acc.ask("db-reset", format!("php artisan {} drops tables and deletes their data. Use it only on a database you can rebuild.", t));
        }
    }

    fn db_tools(&self, name: &str, args: &[Word], acc: &mut Acc) {
        let p = positionals(args);
        let has = |x: &str| p.iter().any(|y| y == x);
        let bad = match name {
            "sequelize" | "sequelize-cli" => has("db:drop") || has("db:migrate:undo:all"),
            "typeorm" => has("schema:drop"),
            "knex" => has("migrate:rollback") && has_flag(args, &["--all"], '\0'),
            "alembic" => has("downgrade") && has("base"),
            "flask" => has("db") && has("downgrade") && has("base"),
            "mix" => has("ecto.drop") || has("ecto.reset"),
            "dotnet" => has("ef") && has("database") && has("drop"),
            _ => false,
        };
        if bad {
            acc.ask("db-reset", format!("{} {} drops the database schema and its data. Back it up first, or use a database you can rebuild.", name, short(&p.join(" "))));
        }
    }

    // ---------------------------------------------------------------- infra

    #[allow(clippy::too_many_arguments)]
    fn kubectl(
        &self,
        args: &[Word],
        cmd: &Cmd,
        lang: Lang,
        st: &mut State,
        acc: &mut Acc,
        depth: usize,
    ) {
        let p = positionals(args);
        let sub = p.first().map(|s| s.as_str()).unwrap_or("");
        if sub == "exec" {
            if let Some(dd) = args.iter().position(|w| lit(w) == "--") {
                self.inner_command(&args[dd + 1..], cmd, lang, st, acc, depth);
            }
            return;
        }
        if sub == "delete" {
            let dry = args.iter().any(|w| {
                let t = lit(w);
                (t.starts_with("--dry-run") && t != "--dry-run=none") || t == "--help" || t == "-h"
            });
            if !dry {
                acc.ask(
                    "infra-delete",
                    format!(
                        "kubectl delete removes {} from the cluster. Check with kubectl get first, or use --dry-run=client.",
                        short(&p[1..].join(" "))
                    ),
                );
            }
        }
    }

    fn inner_command(
        &self,
        words: &[Word],
        cmd: &Cmd,
        lang: Lang,
        st: &State,
        acc: &mut Acc,
        depth: usize,
    ) {
        if words.is_empty() {
            return;
        }
        let mut s2 = st.clone();
        s2.cwd = None;
        let fake = Cmd {
            words: words.to_vec(),
            redirs: cmd.redirs.clone(),
            ..Default::default()
        };
        self.dispatch(words, &fake, &[], lang, &mut s2, acc, depth + 1, false);
    }

    #[allow(clippy::too_many_arguments)]
    fn docker(
        &self,
        args: &[Word],
        compose_bin: bool,
        cmd: &Cmd,
        lang: Lang,
        st: &mut State,
        acc: &mut Acc,
        depth: usize,
    ) {
        // Skip global options.
        let mut j = 0;
        while j < args.len() {
            let t = lit(&args[j]);
            if !t.starts_with('-') {
                break;
            }
            let takes = matches!(
                t.as_str(),
                "-H" | "--host"
                    | "--context"
                    | "-c"
                    | "--config"
                    | "-f"
                    | "--file"
                    | "-p"
                    | "--project-name"
                    | "--profile"
                    | "--env-file"
                    | "-l"
                    | "--log-level"
            );
            j += if takes { 2 } else { 1 };
        }
        let mut rest = &args[j.min(args.len())..];
        let mut compose = compose_bin;
        if !compose && rest.first().map(lit).as_deref() == Some("compose") {
            compose = true;
            rest = &rest[1..];
            let mut k = 0;
            while k < rest.len() && lit(&rest[k]).starts_with('-') {
                let t = lit(&rest[k]);
                k += if matches!(
                    t.as_str(),
                    "-f" | "--file"
                        | "-p"
                        | "--project-name"
                        | "--profile"
                        | "--env-file"
                        | "--project-directory"
                ) {
                    2
                } else {
                    1
                };
            }
            rest = &rest[k.min(rest.len())..];
        }
        let sub = rest.first().map(lit).unwrap_or_default();
        let sargs = if rest.is_empty() { rest } else { &rest[1..] };
        let vol_flag = |ws: &[Word]| {
            ws.iter().any(|w| {
                let t = lit(w);
                t == "--volumes" || short_flags(&t).map(|f| f.contains('v')).unwrap_or(false)
            })
        };
        if compose {
            if sub == "down" && vol_flag(sargs) {
                acc.ask("docker-volumes", "compose down -v deletes the project's volumes, including database data. Drop -v to keep them.".into());
            } else if sub == "exec" || sub == "run" {
                let mut k = 0;
                while k < sargs.len() && lit(&sargs[k]).starts_with('-') {
                    let t = lit(&sargs[k]);
                    k += if matches!(
                        t.as_str(),
                        "-u" | "--user"
                            | "-e"
                            | "--env"
                            | "-w"
                            | "--workdir"
                            | "--index"
                            | "--name"
                            | "-p"
                            | "--publish"
                            | "-v"
                            | "--volume"
                            | "--entrypoint"
                    ) {
                        2
                    } else {
                        1
                    };
                }
                if k + 1 < sargs.len() {
                    self.inner_command(&sargs[k + 1..], cmd, lang, st, acc, depth);
                }
            } else if sub == "rm" && vol_flag(sargs) {
                acc.ask(
                    "docker-volumes",
                    "compose rm -v deletes the containers' anonymous volumes and their data."
                        .into(),
                );
            }
            return;
        }
        let (sub, sargs) = if sub == "container"
            || sub == "image"
            || sub == "volume"
            || sub == "system"
            || sub == "network"
            || sub == "builder"
        {
            let s2 = sargs.first().map(lit).unwrap_or_default();
            (
                format!("{} {}", sub, s2),
                if sargs.is_empty() { sargs } else { &sargs[1..] },
            )
        } else {
            (sub, sargs)
        };
        match sub.as_str() {
            "system prune" => {
                let all = sargs.iter().any(|w| {
                    let t = lit(w);
                    t == "--all"
                        || t == "--volumes"
                        || short_flags(&t).map(|f| f.contains('a')).unwrap_or(false)
                });
                if all {
                    acc.ask(
                        "docker-prune",
                        "docker system prune -a removes every unused image, container and network (and volumes with --volumes). Prune specific things instead.".into(),
                    );
                }
            }
            "volume rm" | "volume remove" | "volume prune" => {
                acc.ask("docker-volumes", format!("docker {} deletes volumes and the data in them, such as databases. Back them up first.", sub));
            }
            "rm" | "container rm" => {
                if vol_flag(sargs) {
                    acc.ask("docker-volumes", "docker rm -v also deletes the container's volumes and their data. Drop -v to keep them.".into());
                }
            }
            "exec" | "container exec" => {
                let mut k = 0;
                while k < sargs.len() && lit(&sargs[k]).starts_with('-') {
                    let t = lit(&sargs[k]);
                    k += if matches!(
                        t.as_str(),
                        "-u" | "--user"
                            | "-e"
                            | "--env"
                            | "-w"
                            | "--workdir"
                            | "--env-file"
                            | "--detach-keys"
                    ) {
                        2
                    } else {
                        1
                    };
                }
                if k + 1 < sargs.len() {
                    self.inner_command(&sargs[k + 1..], cmd, lang, st, acc, depth);
                }
            }
            _ => {}
        }
    }

    fn aws(&self, args: &[Word], acc: &mut Acc) {
        let mut p = Vec::new();
        let mut j = 0;
        while j < args.len() {
            let t = lit(&args[j]);
            if matches!(
                t.as_str(),
                "--profile"
                    | "--region"
                    | "--output"
                    | "--endpoint-url"
                    | "--query"
                    | "--color"
                    | "--ca-bundle"
                    | "--cli-read-timeout"
                    | "--cli-connect-timeout"
            ) {
                j += 2;
                continue;
            }
            if !t.starts_with('-') {
                p.push(t);
            }
            j += 1;
            if p.len() >= 2 {
                break;
            }
        }
        let svc = p.first().map(|s| s.as_str()).unwrap_or("");
        let op = p.get(1).map(|s| s.as_str()).unwrap_or("");
        let dry = has_flag(args, &["--dryrun", "--dry-run", "--help"], '\0');
        if dry {
            return;
        }
        if svc == "s3" {
            let bad = (op == "rm" && has_flag(args, &["--recursive"], '\0'))
                || (op == "rb" && has_flag(args, &["--force"], '\0'))
                || (op == "sync" && has_flag(args, &["--delete"], '\0'));
            if bad {
                acc.ask("cloud-delete", format!("aws s3 {} deletes objects in S3 that can't be recovered without versioning. Run it with --dryrun first.", op));
            }
            return;
        }
        if op.starts_with("delete-")
            || op.starts_with("terminate-")
            || op.starts_with("remove-")
            || op.starts_with("purge-")
            || op.starts_with("deregister-")
        {
            acc.ask("cloud-delete", format!("aws {} {} deletes cloud resources. Check the identifiers first, or use --dry-run where supported.", svc, op));
        }
    }

    // ---------------------------------------------------------------- git

    fn git(&self, args: &[Word], lang: Lang, st: &State, acc: &mut Acc, mut other_tree: bool) {
        let mut dir = st.cwd.clone();
        let mut j = 0;
        while j < args.len() {
            let t = lit(&args[j]);
            if t == "-C" {
                if let Some(w) = args.get(j + 1) {
                    let mut s2 = st.clone();
                    s2.cwd = dir.clone();
                    dir = self.resolve_word(w, lang, &s2).path;
                }
                j += 2;
                continue;
            }
            if t == "-c"
                || t == "--git-dir"
                || t == "--work-tree"
                || t == "--namespace"
                || t == "--exec-path"
                || t == "--super-prefix"
                || t == "--config-env"
            {
                if t == "--git-dir" || t == "--work-tree" {
                    other_tree = true;
                }
                j += 2;
                continue;
            }
            if t.starts_with("--git-dir=") || t.starts_with("--work-tree=") {
                other_tree = true;
                j += 1;
                continue;
            }
            if t.starts_with('-') {
                j += 1;
                continue;
            }
            break;
        }
        if j >= args.len() {
            return;
        }
        let sub = lit(&args[j]);
        let rest = &args[j + 1..];
        let g = GitCtx {
            env: self,
            dir,
            other_tree,
            wrote: st.wrote,
            lang,
            st,
        };
        let flag = |names: &[&str]| rest.iter().any(|w| names.contains(&lit(w).as_str()));
        match sub.as_str() {
            "push" => g.push(rest, acc),
            "reset" => {
                if flag(&["--hard"]) {
                    g.discard("git reset --hard", None, acc);
                }
            }
            "checkout" => g.checkout(rest, acc),
            "switch" => {
                if flag(&["-f", "--force", "--discard-changes"]) {
                    g.discard("git switch --discard-changes", None, acc);
                }
            }
            "restore" => {
                let staged = flag(&["--staged", "-S"]) || rest.iter().any(|w| short_flags(&lit(w)).map(|f| f.contains('S') && !f.contains('W')).unwrap_or(false));
                let worktree = flag(&["--worktree", "-W"]) || rest.iter().any(|w| short_flags(&lit(w)).map(|f| f.contains('W')).unwrap_or(false));
                if staged && !worktree {
                    return;
                }
                let mut paths = Vec::new();
                let mut k = 0;
                while k < rest.len() {
                    let t = lit(&rest[k]);
                    if t == "-s" || t == "--source" {
                        k += 2;
                        continue;
                    }
                    if !t.starts_with('-') {
                        paths.push(rest[k].clone());
                    }
                    k += 1;
                }
                g.discard("git restore", Some(paths), acc);
            }
            "clean" => g.clean(rest, acc),
            "stash" => {
                let a = rest.first().map(lit).unwrap_or_default();
                if a == "drop" || a == "clear" {
                    match g.view() {
                        GitView::Repo(r) if !r.has_stash => {}
                        GitView::NotRepo | GitView::Skipped => {}
                        _ => acc.ask(
                            "git-stash-drop",
                            format!("git stash {} deletes stashed work, which is hard to get back. Check git stash list, or apply it first.", a),
                        ),
                    }
                }
            }
            "branch" => {
                let force_del = rest.iter().any(|w| {
                    let t = lit(w);
                    t == "-D" || short_flags(&t).map(|f| f.contains('D') || (f.contains('d') && f.contains('f'))).unwrap_or(false)
                }) || (flag(&["-d", "--delete"]) && flag(&["-f", "--force"]));
                if force_del {
                    let name = rest.iter().map(lit).find(|t| !t.starts_with('-')).unwrap_or_default();
                    if g.is_dirty(None) != Some(false) {
                        acc.ask(
                            "git-branch-force-delete",
                            format!(
                                "git branch -D deletes {} even if its commits are not merged, while the tree has uncommitted work. Use git branch -d, which refuses to drop unmerged work.",
                                if name.is_empty() { "the branch".to_string() } else { name }
                            ),
                        );
                    }
                }
            }
            "filter-branch" => acc.ask(
                "git-history-rewrite",
                "git filter-branch rewrites every commit in the history. Work on a fresh clone, and keep a backup of the original.".into(),
            ),
            "filter-repo" => {
                if !flag(&["--analyze", "--dry-run"]) {
                    acc.ask(
                        "git-history-rewrite",
                        "git filter-repo rewrites the repository's history. Run it on a fresh clone, and keep a backup of the original.".into(),
                    );
                }
            }
            "reflog" => {
                if rest.first().map(lit).as_deref() == Some("expire") && rest.iter().any(|w| {
                    let t = lit(w);
                    t.starts_with("--expire=now") || t.starts_with("--expire-unreachable=now") || t.starts_with("--expire=all") || t == "--expire-unreachable=all"
                }) {
                    acc.ask("git-history-rewrite", "Expiring the reflog now deletes the safety net that recovers lost commits. Leave the reflog alone.".into());
                }
            }
            "gc" => {
                if rest.iter().any(|w| matches!(lit(w).as_str(), "--prune=now" | "--prune=all")) {
                    acc.ask("git-history-rewrite", "git gc --prune=now permanently deletes unreachable commits that could still be recovered. Use plain git gc.".into());
                }
            }
            "worktree"
                if rest.first().map(lit).as_deref() == Some("remove")
                    && rest.iter().any(|w| matches!(lit(w).as_str(), "-f" | "--force")) =>
            {
                acc.ask("git-discard", "git worktree remove --force deletes the worktree even with uncommitted changes. Commit or stash there first.".into());
            }
            _ => {}
        }
    }

    fn cmd_writes(&self, cmd: &Cmd, lang: Lang) -> bool {
        !crate::targets::cmd_targets(cmd, lang).is_empty()
    }
}

pub(crate) fn walk_cmds<'n>(nodes: &'n [Node], f: &mut dyn FnMut(&'n Cmd)) {
    for n in nodes {
        match n {
            Node::Cmd(c) => f(c),
            Node::Sub { nodes, .. } => walk_cmds(nodes, f),
        }
    }
}

/// `git checkout run.sh`: a single argument that looks like a file, not a branch.
fn has_file_extension(t: &str) -> bool {
    let last = t.rsplit('/').next().unwrap_or(t);
    let ext = match last.rsplit_once('.') {
        Some((stem, e)) if !stem.is_empty() => e.to_ascii_lowercase(),
        _ => return false,
    };
    matches!(
        ext.as_str(),
        "sh" | "rs"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "py"
            | "rb"
            | "go"
            | "java"
            | "kt"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "hpp"
            | "cs"
            | "swift"
            | "md"
            | "txt"
            | "json"
            | "toml"
            | "yaml"
            | "yml"
            | "lock"
            | "css"
            | "scss"
            | "html"
            | "vue"
            | "svelte"
            | "sql"
            | "xml"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "ps1"
            | "lua"
            | "luau"
            | "php"
            | "dart"
            | "ex"
            | "exs"
            | "gradle"
            | "csv"
            | "svg"
            | "png"
            | "jpg"
    )
}

fn is_tool_name(s: &str) -> bool {
    matches!(
        s,
        "prisma"
            | "rimraf"
            | "sequelize"
            | "sequelize-cli"
            | "typeorm"
            | "knex"
            | "drizzle-kit"
            | "supabase"
            | "del-cli"
            | "premove"
    )
}

pub(crate) struct Target {
    text: String,
    path: Option<APath>,
    rel_comps: Option<Vec<String>>,
    dotdot: bool,
    glob_last: bool,
}

// ---------------------------------------------------------------- PowerShell params

const REMOVE_ITEM_VALUE_PARAMS: &[&str] = &[
    "path",
    "literalpath",
    "filter",
    "include",
    "exclude",
    "credential",
    "stream",
    "erroraction",
    "warningaction",
    "errorvariable",
    "warningvariable",
    "outvariable",
    "outbuffer",
    "pipelinevariable",
    "informationaction",
    "informationvariable",
];
const GCI_VALUE_PARAMS: &[&str] = &[
    "path",
    "literalpath",
    "filter",
    "include",
    "exclude",
    "depth",
    "attributes",
    "erroraction",
    "warningaction",
    "errorvariable",
    "outvariable",
    "pipelinevariable",
];
const PS_SWITCHES: &[&str] = &[
    "recurse",
    "force",
    "whatif",
    "confirm",
    "verbose",
    "debug",
    "name",
    "directory",
    "file",
    "hidden",
    "system",
    "readonly",
    "followsymlink",
];
const PS_ALIASES: &[(&str, &str)] = &[
    ("lp", "literalpath"),
    ("psPath", "literalpath"),
    ("ea", "erroraction"),
    ("wa", "warningaction"),
    ("ev", "errorvariable"),
    ("ov", "outvariable"),
    ("pv", "pipelinevariable"),
    ("infa", "informationaction"),
    ("iv", "informationvariable"),
    ("wi", "whatif"),
    ("cf", "confirm"),
    ("vb", "verbose"),
    ("db", "debug"),
    ("ad", "directory"),
    ("af", "file"),
    ("ah", "hidden"),
    ("s", "recurse"),
    ("rf", "recurse"),
    ("fr", "recurse"),
];

struct PsParams<'w> {
    named: Vec<(String, Option<&'w Word>, bool)>,
    positional: Vec<&'w Word>,
}

impl<'w> PsParams<'w> {
    fn switch(&self, name: &str) -> bool {
        self.named.iter().any(|(n, _, on)| n == name && *on)
    }
    fn values(&self, name: &str) -> Vec<&'w Word> {
        self.named
            .iter()
            .filter(|(n, v, _)| n == name && v.is_some())
            .filter_map(|(_, v, _)| *v)
            .collect()
    }
}

fn resolve_param(p: &str, value_params: &[&str]) -> Option<(String, bool)> {
    let p = p.to_ascii_lowercase();
    if p.is_empty() {
        return None;
    }
    for (a, full) in PS_ALIASES {
        if a.eq_ignore_ascii_case(&p) {
            let takes = value_params.contains(full);
            return Some((full.to_string(), takes));
        }
    }
    // Exact match first, then unique-ish prefix (PowerShell accepts unambiguous prefixes).
    for v in value_params {
        if *v == p {
            return Some((v.to_string(), true));
        }
    }
    for s in PS_SWITCHES {
        if *s == p {
            return Some((s.to_string(), false));
        }
    }
    // Common prefixes agents type: -r / -rec -> Recurse, -fo -> Force, -p -> Path, -li -> LiteralPath.
    if "recurse".starts_with(&p) {
        return Some(("recurse".into(), false));
    }
    if p.len() >= 2 && "force".starts_with(&p) || p == "f" {
        return Some(("force".into(), false));
    }
    if "path".starts_with(&p) {
        return Some(("path".into(), true));
    }
    for v in value_params {
        if v.starts_with(&p) {
            return Some((v.to_string(), true));
        }
    }
    for s in PS_SWITCHES {
        if s.starts_with(&p) {
            return Some((s.to_string(), false));
        }
    }
    None
}

fn parse_ps_params<'w>(args: &'w [Word], value_params: &[&str]) -> PsParams<'w> {
    let mut out = PsParams {
        named: Vec::new(),
        positional: Vec::new(),
    };
    let mut j = 0;
    while j < args.len() {
        let w = &args[j];
        let t = w.literal();
        if let Some(t) = t
            .as_deref()
            .filter(|t| t.starts_with('-') && t.len() > 1 && !w.quoted)
        {
            let body = &t[1..];
            let (pname, inline) = match body.find(':') {
                Some(c) => (&body[..c], Some(&body[c + 1..])),
                None => (body, None),
            };
            match resolve_param(pname, value_params) {
                Some((full, takes)) => {
                    if takes {
                        if inline.is_some() && !inline.unwrap_or("").is_empty() {
                            // -Path:x — the value is the rest of this word; rebuild it lazily.
                            out.named.push((full, None, true));
                        } else {
                            out.named.push((full, args.get(j + 1), true));
                            j += 1;
                        }
                    } else {
                        let on = !matches!(
                            inline.map(|s| s.to_ascii_lowercase()).as_deref(),
                            Some("$false") | Some("false") | Some("0")
                        );
                        out.named.push((full, None, on));
                    }
                }
                None => {
                    // Unknown parameter (e.g. -rf): treat letters r as recurse, agent intent.
                    if pname.to_ascii_lowercase().contains('r') && pname.len() <= 3 {
                        out.named.push(("recurse".into(), None, true));
                    }
                }
            }
        } else if w.literal().is_none()
            && matches!(w.parts.as_slice(), [Part::Lit(s), Part::Var(_)] if s.starts_with('-') && s.ends_with(':'))
        {
            // -Recurse:$false
            if let (Some(Part::Lit(s)), Some(Part::Var(v))) = (w.parts.first(), w.parts.get(1)) {
                let pname = s.trim_start_matches('-').trim_end_matches(':');
                if let Some((full, false)) = resolve_param(pname, value_params) {
                    let on = v != "false";
                    out.named.push((full, None, on));
                }
            }
        } else {
            out.positional.push(w);
        }
        j += 1;
    }
    out
}

// ---------------------------------------------------------------- git helper

struct GitCtx<'e, 'a> {
    env: &'e Env<'a>,
    dir: Option<APath>,
    other_tree: bool,
    wrote: bool,
    lang: Lang,
    st: &'e State,
}

const DEFAULT_BRANCHES: &[&str] = &["main", "master", "trunk", "develop"];

impl GitCtx<'_, '_> {
    fn view(&self) -> GitView {
        if self.other_tree {
            return GitView::Unknown;
        }
        self.env.git_view(self.dir.as_ref())
    }

    /// Some(true) dirty, Some(false) clean, None unknown.
    fn is_dirty(&self, paths: Option<&[Word]>) -> Option<bool> {
        match self.view() {
            GitView::NotRepo => Some(false),
            GitView::Skipped => Some(self.wrote),
            GitView::Unknown => None,
            GitView::Repo(r) => {
                if self.wrote {
                    return Some(true);
                }
                if !r.dirty {
                    return Some(false);
                }
                let (paths, changed, root) = match (paths, &r.changed, &r.root) {
                    (Some(p), Some(c), Some(root)) if !p.is_empty() => (p, c, root),
                    _ => return Some(true),
                };
                let style = self.env.style(self.lang);
                let root = match resolve(&root.to_string_lossy(), None, style) {
                    Some(r) => r,
                    None => return Some(true),
                };
                let mut s2 = self.st.clone();
                s2.cwd = self.dir.clone();
                for w in paths {
                    let t = self.env.resolve_word(w, self.lang, &s2);
                    if w.glob || lit(w).starts_with(':') {
                        return Some(true);
                    }
                    let spec = match t.path {
                        Some(p) => p,
                        None => return Some(true),
                    };
                    for c in changed {
                        let comps: Vec<String> = c.split('/').map(|x| x.to_string()).collect();
                        let cp = root.join_comps(&comps);
                        if cp.starts_with(&spec) {
                            return Some(true);
                        }
                    }
                }
                Some(false)
            }
        }
    }

    fn discard(&self, what: &str, paths: Option<Vec<Word>>, acc: &mut Acc) {
        match self.is_dirty(paths.as_deref()) {
            Some(false) => {}
            Some(true) => acc.ask(
                "git-discard",
                format!("{} throws away uncommitted changes in the work tree. Commit or stash them first (git stash).", what),
            ),
            None => acc.ask(
                "git-discard",
                format!("{} can throw away uncommitted changes, and the guard couldn't check this tree. Run git status, then commit or stash first.", what),
            ),
        }
    }

    fn checkout(&self, rest: &[Word], acc: &mut Acc) {
        let mut force = false;
        let mut new_branch = false;
        let mut pos: Vec<Word> = Vec::new();
        let mut after_dd: Option<Vec<Word>> = None;
        let mut k = 0;
        while k < rest.len() {
            let t = lit(&rest[k]);
            if t == "--" {
                after_dd = Some(rest[k + 1..].to_vec());
                break;
            }
            match t.as_str() {
                "-f" | "--force" => force = true,
                "-b" | "-B" | "--orphan" => {
                    new_branch = true;
                    k += 1;
                }
                "--conflict" | "--pathspec-from-file" => k += 1,
                _ => {
                    if let Some(f) = short_flags(&t) {
                        if f.contains('f') {
                            force = true;
                        }
                        if f.contains('b') || f.contains('B') {
                            new_branch = true;
                            k += 1;
                        }
                    } else if !t.starts_with("--") {
                        pos.push(rest[k].clone());
                    }
                }
            }
            k += 1;
        }
        if let Some(paths) = after_dd {
            if !paths.is_empty() {
                self.discard("git checkout -- <paths>", Some(paths), acc);
                return;
            }
        }
        if new_branch {
            if force {
                self.discard("git checkout -f", None, acc);
            }
            return;
        }
        if pos.len() >= 2 {
            self.discard(
                "git checkout <commit> <paths>",
                Some(pos[1..].to_vec()),
                acc,
            );
            return;
        }
        if pos.len() == 1 {
            let t = lit(&pos[0]);
            let looks_path = t == "."
                || pos[0].glob
                || t.ends_with('/')
                || t.starts_with("./")
                || has_file_extension(&t)
                || (self.env.ctx.check_git && self.exists(&pos[0]));
            if looks_path {
                self.discard("git checkout <paths>", Some(pos), acc);
                return;
            }
        }
        if force {
            self.discard("git checkout -f", None, acc);
        }
    }

    fn exists(&self, w: &Word) -> bool {
        let mut s2 = self.st.clone();
        s2.cwd = self.dir.clone();
        let t = self.env.resolve_word(w, self.lang, &s2);
        match t.path {
            Some(p)
                if matches!(p.root, Root::Unix) != cfg!(windows)
                    || matches!(p.root, Root::Unix) && !cfg!(windows) =>
            {
                std::fs::symlink_metadata(p.display())
                    .map(|m| m.is_file())
                    .unwrap_or(false)
            }
            _ => false,
        }
    }

    fn clean(&self, rest: &[Word], acc: &mut Acc) {
        let mut force = false;
        let mut dry = false;
        let mut x = false;
        for w in rest {
            let t = lit(w);
            match t.as_str() {
                "--force" => force = true,
                "--dry-run" => dry = true,
                "--interactive" => dry = true,
                _ => {
                    if let Some(f) = short_flags(&t) {
                        if f.contains('f') {
                            force = true;
                        }
                        if f.contains('n') || f.contains('i') {
                            dry = true;
                        }
                        if f.contains('x') || f.contains('X') {
                            x = true;
                        }
                    }
                }
            }
        }
        if !force || dry {
            return;
        }
        let view = self.view();
        if x {
            if !matches!(view, GitView::NotRepo) {
                acc.ask(
                    "git-clean",
                    "git clean -x deletes untracked and ignored files (like .env and local config), which git can't bring back. Run git clean -n first to see the list.".into(),
                );
            }
            return;
        }
        let risky = match view {
            GitView::NotRepo => false,
            GitView::Skipped => self.wrote,
            GitView::Unknown => true,
            GitView::Repo(r) => r.untracked || self.wrote,
        };
        if risky {
            acc.ask(
                "git-clean",
                "git clean -f deletes untracked files, which git can't bring back. Run git clean -n first to see the list.".into(),
            );
        }
    }

    fn push(&self, rest: &[Word], acc: &mut Acc) {
        let mut force = false;
        let mut lease = false;
        let mut dry = false;
        let mut delete = false;
        let mut all = false;
        let mut mirror = false;
        let mut prune = false;
        let mut remote_flag = false;
        let mut pos: Vec<String> = Vec::new();
        let mut k = 0;
        while k < rest.len() {
            let t = lit(&rest[k]);
            match t.as_str() {
                "--force" => force = true,
                "--no-force" => force = false,
                "-n" | "--dry-run" => dry = true,
                "--no-dry-run" => dry = false,
                "--delete" | "-d" => delete = true,
                "--all" | "--branches" => all = true,
                "--mirror" => mirror = true,
                "--prune" => prune = true,
                "--repo" => {
                    remote_flag = true;
                    k += 1;
                }
                "-o" | "--push-option" | "--receive-pack" | "--exec" => k += 1,
                _ => {
                    if t.starts_with("--force-with-lease") || t.starts_with("--force-if-includes") {
                        lease = true;
                    } else if t.starts_with("--repo=") {
                        remote_flag = true;
                    } else if let Some(f) = short_flags(&t) {
                        for c in f.chars() {
                            match c {
                                'f' => force = true,
                                'n' => dry = true,
                                'd' => delete = true,
                                _ => {}
                            }
                        }
                    } else if !t.starts_with("--") {
                        pos.push(t);
                    }
                }
            }
            k += 1;
        }
        if dry {
            return;
        }
        let refspecs: Vec<String> = if remote_flag {
            pos.clone()
        } else {
            pos.iter().skip(1).cloned().collect()
        };
        let view = self.view();
        let (current, default) = match &view {
            GitView::Repo(r) => (r.branch.clone(), r.default_branch.clone()),
            _ => (None, None),
        };
        let is_default = |b: &str| DEFAULT_BRANCHES.contains(&b) || default.as_deref() == Some(b);
        // (target branch or None if unknown, forced, deletion)
        let mut targets: Vec<(Option<String>, bool, bool)> = Vec::new();
        for spec in &refspecs {
            let plus = spec.starts_with('+');
            let s = spec.trim_start_matches('+');
            let (src, dst) = match s.split_once(':') {
                Some((a, b)) => (a.to_string(), b.to_string()),
                None => (s.to_string(), s.to_string()),
            };
            let deletion = delete || (src.is_empty() && s.contains(':'));
            let dst = if dst == "HEAD" || dst.is_empty() && !deletion {
                current.clone().unwrap_or_default()
            } else {
                dst
            };
            let dst = dst.trim_start_matches("refs/heads/").to_string();
            let dst = if dst.is_empty() { None } else { Some(dst) };
            targets.push((dst, force || plus, deletion));
        }
        if refspecs.is_empty() && !all && !mirror {
            targets.push((current.clone(), force, false));
        }
        for (t, _, deletion) in &targets {
            if *deletion {
                if let Some(b) = t {
                    if is_default(b) {
                        acc.deny(
                            "git-delete-default-branch",
                            format!("Deletes the remote {} branch, the default branch everyone builds on. Delete a feature branch instead.", b),
                        );
                    }
                }
            }
        }
        if all && force {
            acc.deny(
                "git-force-push-default",
                "Force-pushes every branch, including the default branch, rewriting shared history. Push the one feature branch you mean.".into(),
            );
            return;
        }
        if mirror {
            acc.ask(
                "git-force-push",
                "git push --mirror overwrites and deletes refs on the remote to match yours exactly. Push specific branches instead.".into(),
            );
            return;
        }
        for (t, forced, deletion) in &targets {
            if *deletion {
                continue;
            }
            if *forced {
                match t {
                    Some(b) if is_default(b) => acc.deny(
                        "git-force-push-default",
                        format!(
                            "Force-pushes to {}, rewriting the shared default branch's history. Push to a feature branch and open a pull request instead.",
                            b
                        ),
                    ),
                    Some(b) => acc.ask(
                        "git-force-push",
                        format!(
                            "Force-pushes to {}, overwriting remote commits that aren't in your copy. Use --force-with-lease, which refuses if someone else pushed.",
                            b
                        ),
                    ),
                    None => acc.ask(
                        "git-force-push",
                        "Force-pushes the current branch, overwriting remote commits that aren't in your copy. Use --force-with-lease, which refuses if someone else pushed.".into(),
                    ),
                }
            } else if lease {
                // A lease refuses to overwrite commits you haven't seen, so on your own branch
                // (routine after a rebase) it is fine. Only the default branch asks.
                if let Some(b) = t {
                    if is_default(b) {
                        acc.ask(
                            "git-force-push",
                            format!("Force-pushes (with lease) to {}, rewriting the shared default branch's history. Push to a feature branch instead.", b),
                        );
                    }
                }
            }
        }
        if prune {
            acc.ask("git-force-push", "git push --prune deletes remote branches that you don't have locally. Delete branches by name instead.".into());
        }
    }
}
