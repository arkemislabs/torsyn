//! Command line interface: `torsyn <command>`.
//!
//! A small hand-written parser that behaves like v0.5's argparse one: the same commands and options,
//! unique prefixes of long options (`--dry` for `--dry-run`), `--opt=value`, `-k5`, `--` and the same
//! usage, help and error texts (exit code 2 on a usage error).

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::checks;
use crate::cli_help;
use crate::compiler::loads_proposal;
use crate::error::{Error, Result};
use crate::hooks;
use crate::install;
use crate::library::{
    find_project, new_id, now_iso, Library, Rule, ACTIVE, GUIDANCE, INACTIVE, PERSONAL,
};
use crate::mcp;
use crate::memory::Memory;
use crate::pyjson::{self, py_str, repr_str};
use crate::pypath;
use crate::pytext;
use crate::record;
use crate::setup;

macro_rules! say {
    ($w:expr) => {{ let _ = writeln!($w); }};
    ($w:expr, $($arg:tt)*) => {{ let _ = writeln!($w, $($arg)*); }};
}

// ---------------------------------------------------------------- parser

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Flag,
    Value,
    Append,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ty {
    Str,
    Int,
    Float,
}

#[derive(Clone, Copy)]
struct Opt {
    flags: &'static [&'static str],
    dest: &'static str,
    kind: Kind,
    ty: Ty,
    choices: Option<&'static [&'static str]>,
}

#[derive(Clone, Copy)]
struct Pos {
    dest: &'static str,
    optional: bool,
    choices: Option<&'static [&'static str]>,
}

const HELP: Opt = Opt {
    flags: &["-h", "--help"],
    dest: "help",
    kind: Kind::Flag,
    ty: Ty::Str,
    choices: None,
};
const ROOT: Opt = Opt {
    flags: &["--root"],
    dest: "root",
    kind: Kind::Value,
    ty: Ty::Str,
    choices: None,
};
const VERSION: Opt = Opt {
    flags: &["--version"],
    dest: "version",
    kind: Kind::Flag,
    ty: Ty::Str,
    choices: None,
};

const fn flag(name: &'static [&'static str], dest: &'static str) -> Opt {
    Opt {
        flags: name,
        dest,
        kind: Kind::Flag,
        ty: Ty::Str,
        choices: None,
    }
}

const fn value(name: &'static [&'static str], dest: &'static str, ty: Ty) -> Opt {
    Opt {
        flags: name,
        dest,
        kind: Kind::Value,
        ty,
        choices: None,
    }
}

const fn append(name: &'static [&'static str], dest: &'static str) -> Opt {
    Opt {
        flags: name,
        dest,
        kind: Kind::Append,
        ty: Ty::Str,
        choices: None,
    }
}

const fn pos(dest: &'static str) -> Pos {
    Pos {
        dest,
        optional: false,
        choices: None,
    }
}

pub const COMMANDS: [&str; 23] = [
    "setup",
    "doctor",
    "init",
    "uninstall",
    "hook",
    "mcp",
    "propose",
    "remember",
    "add-check",
    "list",
    "show",
    "enable",
    "disable",
    "mode",
    "test",
    "recall",
    "review",
    "graph",
    "log",
    "crew",
    "freeze",
    "unfreeze",
    "digest",
];

fn spec(cmd: &str) -> (Vec<Opt>, Vec<Pos>) {
    let mut opts = vec![HELP, ROOT];
    let mut ps = Vec::new();
    match cmd {
        "setup" => {
            opts.push(flag(&["--remove"], "remove"));
            opts.push(value(&["--only"], "only", Ty::Str));
            opts.push(flag(&["--manual"], "manual"));
        }
        "init" => opts.push(flag(&["--shared"], "shared")),
        "hook" => ps.push(Pos {
            dest: "event",
            optional: false,
            choices: Some(&hooks::EVENTS),
        }),
        "propose" => {
            ps.push(Pos {
                dest: "file",
                optional: true,
                choices: None,
            });
            opts.push(flag(&["--dry-run"], "dry_run"));
        }
        "remember" => {
            ps.push(pos("text"));
            opts.push(Opt {
                flags: &["--kind"],
                dest: "kind",
                kind: Kind::Value,
                ty: Ty::Str,
                choices: Some(&["fact", "rule"]),
            });
            opts.push(value(&["--importance"], "importance", Ty::Float));
            opts.push(append(&["--tag"], "tag"));
            opts.push(value(&["--supersedes"], "supersedes", Ty::Str));
            opts.push(append(&["--keyword"], "keyword"));
            opts.push(append(&["--path"], "path"));
            opts.push(append(&["--command"], "command"));
        }
        "add-check" => ps.push(pos("file")),
        "list" => opts.push(flag(&["--all"], "all")),
        "show" | "enable" | "disable" => ps.push(pos("id")),
        "mode" => {
            ps.push(pos("id"));
            ps.push(Pos {
                dest: "mode",
                optional: false,
                choices: Some(&["block", "warn"]),
            });
        }
        "recall" => {
            ps.push(pos("query"));
            opts.push(value(&["-k"], "k", Ty::Int));
        }
        "review" => opts.push(flag(&["--prune"], "prune")),
        "graph" => {
            opts.push(value(&["--out"], "out", Ty::Str));
            opts.push(flag(&["--no-open"], "no_open"));
        }
        "log" => opts.push(value(&["-n"], "n", Ty::Int)),
        "crew" => ps.push(Pos {
            dest: "name",
            optional: true,
            choices: None,
        }),
        "freeze" => ps.push(pos("dir")),
        "digest" => {
            opts.push(value(&["--session"], "session", Ty::Str));
            opts.push(flag(&["--done"], "done"));
            opts.push(value(&["--end"], "end", Ty::Int));
        }
        _ => {}
    }
    (opts, ps)
}

#[derive(Default, Debug)]
pub struct Args {
    pub cmd: String,
    pub root: Option<String>,
    flags: HashSet<&'static str>,
    vals: HashMap<&'static str, String>,
    lists: HashMap<&'static str, Vec<String>>,
}

impl Args {
    fn flag(&self, k: &str) -> bool {
        self.flags.contains(k)
    }
    fn val(&self, k: &str) -> Option<&str> {
        self.vals.get(k).map(String::as_str)
    }
    fn list(&self, k: &str) -> Vec<String> {
        self.lists.get(k).cloned().unwrap_or_default()
    }
}

enum Stop {
    /// usage error: (command or "" for the main parser, message)
    Usage(String, String),
    Help(String),
    Version,
}

fn is_negative_number(t: &str) -> bool {
    let s = &t[1..];
    if s.is_empty() {
        return false;
    }
    let (int, frac) = match s.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    match frac {
        None => int.chars().all(|c| c.is_ascii_digit()),
        Some(f) => {
            int.chars().all(|c| c.is_ascii_digit())
                && !f.is_empty()
                && f.chars().all(|c| c.is_ascii_digit())
        }
    }
}

/// What a token is for argparse: an option (with its explicit `=value`), or a positional value.
enum Tok<'a> {
    Opt(Opt, Option<String>),
    Unknown,
    Positional,
    Ambiguous(Vec<&'a str>),
}

fn classify<'a>(t: &str, opts: &'a [Opt]) -> Tok<'a> {
    if !t.starts_with('-') || t.len() == 1 {
        return Tok::Positional;
    }
    let find = |name: &str| opts.iter().find(|o| o.flags.contains(&name)).copied();
    if let Some(o) = find(t) {
        return Tok::Opt(o, None);
    }
    if let Some((name, v)) = t.split_once('=') {
        if let Some(o) = find(name) {
            return Tok::Opt(o, Some(v.to_string()));
        }
    }
    // unique prefixes of long options
    if t.starts_with("--") {
        let (name, explicit) = match t.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (t, None),
        };
        let matches: Vec<(&'a str, Opt)> = opts
            .iter()
            .flat_map(|o| {
                o.flags
                    .iter()
                    .filter(|f| f.starts_with("--") && f.starts_with(name))
                    .map(move |f| (*f, *o))
            })
            .collect();
        if matches.len() > 1 {
            return Tok::Ambiguous(matches.iter().map(|m| m.0).collect());
        }
        if let Some((_, o)) = matches.first() {
            return Tok::Opt(*o, explicit);
        }
    } else if t.len() > 2 {
        // -k5: a short option with its value attached
        if let Some(o) = find(&t[..2]) {
            if o.kind != Kind::Flag {
                return Tok::Opt(o, Some(t[2..].to_string()));
            }
        }
    }
    if is_negative_number(t) || t.contains(' ') {
        return Tok::Positional;
    }
    Tok::Unknown
}

fn opt_name(o: &Opt) -> String {
    o.flags.join("/")
}

fn check_value(
    name: &str,
    ty: Ty,
    choices: Option<&[&str]>,
    v: &str,
) -> std::result::Result<(), String> {
    match ty {
        Ty::Int if pyjson::parse_py_int(v).is_none() => {
            return Err(format!(
                "argument {name}: invalid int value: {}",
                repr_str(v)
            ));
        }
        Ty::Float if pyjson::parse_py_float(v).is_none() => {
            return Err(format!(
                "argument {name}: invalid float value: {}",
                repr_str(v)
            ));
        }
        _ => {}
    }
    if let Some(c) = choices {
        if !c.contains(&v) {
            return Err(format!(
                "argument {name}: invalid choice: {} (choose from {})",
                repr_str(v),
                c.join(", ")
            ));
        }
    }
    Ok(())
}

/// Parse one parser's tokens. Returns the leftover (unrecognized) tokens.
fn parse_into(
    cmd: &str,
    toks: &[String],
    opts: &[Opt],
    positionals: &[Pos],
    args: &mut Args,
    stop_at_first_positional: bool,
) -> std::result::Result<(Vec<String>, Vec<String>), Stop> {
    let usage = |msg: String| Stop::Usage(cmd.to_string(), msg);
    let mut extras = Vec::new();
    let mut posv: Vec<String> = Vec::new();
    let mut i = 0;
    let mut dashdash = false;
    while i < toks.len() {
        let t = &toks[i];
        if dashdash {
            posv.push(t.clone());
            i += 1;
            continue;
        }
        if t == "--" {
            dashdash = true;
            i += 1;
            continue;
        }
        match classify(t, opts) {
            Tok::Positional => {
                if stop_at_first_positional {
                    return Ok((extras, toks[i..].to_vec()));
                }
                posv.push(t.clone());
                i += 1;
            }
            Tok::Unknown => {
                extras.push(t.clone());
                i += 1;
            }
            Tok::Ambiguous(m) => {
                return Err(usage(format!(
                    "ambiguous option: {t} could match {}",
                    m.join(", ")
                )))
            }
            Tok::Opt(o, explicit) => {
                i += 1;
                let name = opt_name(&o);
                match o.kind {
                    Kind::Flag => {
                        if explicit.is_some() {
                            return Err(usage(format!(
                                "argument {name}: ignored explicit argument {}",
                                repr_str(explicit.as_deref().unwrap_or(""))
                            )));
                        }
                        match o.dest {
                            "help" => return Err(Stop::Help(cmd.to_string())),
                            "version" => return Err(Stop::Version),
                            d => {
                                args.flags.insert(d);
                            }
                        }
                    }
                    Kind::Value | Kind::Append => {
                        let v = match explicit {
                            Some(v) => v,
                            None => {
                                let next = toks.get(i).filter(|n| {
                                    n.as_str() != "--"
                                        && matches!(classify(n, opts), Tok::Positional)
                                });
                                match next {
                                    Some(n) => {
                                        i += 1;
                                        n.clone()
                                    }
                                    None => {
                                        return Err(usage(format!(
                                            "argument {name}: expected one argument"
                                        )))
                                    }
                                }
                            }
                        };
                        check_value(&name, o.ty, o.choices, &v).map_err(usage)?;
                        if o.kind == Kind::Append {
                            args.lists.entry(o.dest).or_default().push(v);
                        } else if o.dest == "root" {
                            args.root = Some(v);
                        } else {
                            args.vals.insert(o.dest, v);
                        }
                    }
                }
            }
        }
    }
    let mut it = posv.into_iter();
    let mut missing = Vec::new();
    for p in positionals {
        match it.next() {
            Some(v) => {
                check_value(p.dest, Ty::Str, p.choices, &v).map_err(usage)?;
                args.vals.insert(p.dest, v);
            }
            None if !p.optional => missing.push(p.dest),
            None => {}
        }
    }
    if !missing.is_empty() {
        return Err(usage(format!(
            "the following arguments are required: {}",
            missing.join(", ")
        )));
    }
    extras.extend(it);
    Ok((extras, Vec::new()))
}

fn parse(argv: &[String]) -> std::result::Result<Args, Stop> {
    let mut args = Args::default();
    let main_opts = [HELP, VERSION, ROOT];
    let (mut extras, rest) = parse_into("", argv, &main_opts, &[], &mut args, true)?;
    let Some(cmd) = rest.first() else {
        return Err(Stop::Usage(
            String::new(),
            "the following arguments are required: cmd".into(),
        ));
    };
    if !COMMANDS.contains(&cmd.as_str()) {
        return Err(Stop::Usage(
            String::new(),
            format!(
                "argument cmd: invalid choice: {} (choose from {})",
                repr_str(cmd),
                COMMANDS.join(", ")
            ),
        ));
    }
    args.cmd = cmd.clone();
    let (opts, ps) = spec(cmd);
    let (sub_extras, _) = parse_into(cmd, &rest[1..], &opts, &ps, &mut args, false)?;
    extras.extend(sub_extras);
    if !extras.is_empty() {
        return Err(Stop::Usage(
            String::new(),
            format!("unrecognized arguments: {}", extras.join(" ")),
        ));
    }
    Ok(args)
}

// ---------------------------------------------------------------- helpers

fn cwd() -> PathBuf {
    pypath::resolve(
        &std::env::current_dir()
            .map(pypath::strip_verbatim)
            .unwrap_or_default(),
    )
}

fn given_root(a: &Args) -> Option<PathBuf> {
    a.root
        .as_deref()
        .filter(|r| !r.is_empty())
        .map(|r| pypath::resolve(&pypath::py_path(r)))
}

/// --root, else the nearest folder holding .torsyn/, else the working directory.
fn root_of(a: &Args) -> PathBuf {
    if let Some(r) = given_root(a) {
        return r;
    }
    let cwd = cwd();
    for cand in cwd.ancestors() {
        if cand.join(".torsyn").is_dir() {
            return cand.to_path_buf();
        }
    }
    cwd
}

/// The project you're in (or --root), or None outside any project.
fn project_of(a: &Args) -> Option<PathBuf> {
    if let Some(r) = given_root(a) {
        return Some(r);
    }
    find_project(Some(&cwd()))
}

fn label(r: &Rule) -> String {
    if r.enforced() {
        return if r.mode == "warn" {
            "ENFORCED/warn".into()
        } else {
            "ENFORCED".into()
        };
    }
    if r.expired() {
        return "ENDED".into();
    }
    if r.live() {
        return if r.kind == "fact" || r.kind == "decision" {
            r.kind.to_uppercase()
        } else {
            "LESSON (memory, never blocks)".into()
        };
    }
    r.status.to_uppercase()
}

fn first10(s: &str) -> &str {
    pytext::take(s, 10)
}

pub fn rule_text(r: &Rule) -> String {
    let mine = if r.scope == PERSONAL {
        ", personal"
    } else {
        ""
    };
    let until = match r.expires_at.as_deref() {
        Some(e) if !e.is_empty() && !r.expired() => format!(", until {}", first10(e)),
        _ => String::new(),
    };
    format!(
        "{}  [{}{mine}{until}]  imp={}  {}",
        r.id,
        label(r),
        pyjson::fmt_fixed(r.importance_f64(), 1),
        r.requirement
    )
}

fn owner(a: &Args, err: &mut dyn Write) -> Result<Option<Library>> {
    let id = a.val("id").unwrap_or("");
    let lib = Library::owner(project_of(a).as_deref(), id)?;
    if lib.is_none() {
        say!(err, "no rule {id} (torsyn list shows the ids)");
    }
    Ok(lib)
}

fn key<'a>(data: &'a Value, k: &str) -> Result<&'a Value> {
    match data {
        Value::Object(m) => m.get(k).ok_or_else(|| Error::key(k)),
        other => Err(Error::type_error(format!(
            "{} indices must be integers or slices, not str",
            pyjson::type_name(other)
        ))),
    }
}

// ---------------------------------------------------------------- commands

fn cmd_init(a: &Args, out: &mut dyn Write) -> Result<i32> {
    for note in install::init(&root_of(a), a.flag("shared"), None, None)? {
        say!(out, "{note}");
    }
    say!(
        out,
        "Done. Restart Claude Code in this repo so it loads the torsyn server. Then just correct your agent: it \
         records the lesson itself, and enforceable ones are checked before every tool call."
    );
    Ok(0)
}

fn cmd_setup(a: &Args, out: &mut dyn Write) -> Result<i32> {
    let s = setup::Setup::new(None);
    if a.flag("manual") {
        say!(out, "{}", s.manual());
        return Ok(0);
    }
    let only: Option<Vec<String>> = a.val("only").filter(|o| !o.is_empty()).map(|o| {
        o.split(',')
            .map(|t| pytext::strip(t).to_lowercase())
            .collect()
    });
    let remove = a.flag("remove");
    let reports = s.all(remove, only.as_deref());
    let found: Vec<&setup::Report> = reports.iter().filter(|r| r.found).collect();
    if found.is_empty() {
        say!(out, "No coding tool found on this computer (looked for Claude Code, Codex, OpenCode, Cursor, Gemini CLI).");
        say!(
            out,
            "If you use another one, follow `torsyn setup --manual`."
        );
        return Ok(1);
    }
    for r in &found {
        say!(out, "\n{}:", r.tool);
        for d in &r.done {
            say!(out, "  done: {d}");
        }
        for t in &r.todo {
            say!(out, "  to do: {t}");
        }
    }
    let missing: Vec<&str> = reports
        .iter()
        .filter(|r| !r.found)
        .map(|r| r.tool.as_str())
        .collect();
    if !missing.is_empty() && !remove {
        say!(
            out,
            "\nNot found on this computer (skipped): {}.",
            missing.join(", ")
        );
    }
    if !remove {
        say!(out, "\nTorsyn is now on in every project. Just correct your agent as usual; it saves the lessons itself.");
    }
    Ok(0)
}

fn cmd_doctor(out: &mut dyn Write) -> Result<i32> {
    let (ok, lines) = setup::doctor(Some(&cwd()), None, None)?;
    say!(out, "{}", lines.join("\n"));
    say!(
        out,
        "{}",
        if ok {
            "\nAll good."
        } else {
            "\nSomething needs attention (see [!!] above)."
        }
    );
    Ok(if ok { 0 } else { 1 })
}

fn cmd_uninstall(a: &Args, out: &mut dyn Write) -> Result<i32> {
    for p in install::uninstall_hooks(&root_of(a))? {
        say!(out, "removed Torsyn from {}", pypath::display(&p));
    }
    Ok(0)
}

fn read_stdin() -> String {
    let mut buf = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut buf);
    pytext::universal_newlines(&String::from_utf8_lossy(&buf))
}

/// Fallback for clients without MCP: the same validation and saving as the torsyn_record tool.
/// Exit 0 = saved (or dry run OK). Exit 1 = nothing saved; the problems are printed.
fn cmd_propose(a: &Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32> {
    let root = root_of(a);
    let file = a.val("file").unwrap_or("-");
    let src = if file == "-" {
        None
    } else {
        Some(pypath::py_path(file))
    };
    let raw = match &src {
        None => read_stdin(),
        Some(p) => pytext::read_text(p)?,
    };
    let (proposal, repaired) = match loads_proposal(&raw) {
        Ok(x) => x,
        Err(e) => {
            say!(err, "NOT SAVED: {e}");
            say!(err, "Tip: write the JSON with your file tool and pass the path; shells mangle backslashes.");
            return Ok(1);
        }
    };
    if repaired {
        say!(
            out,
            "note: repaired unescaped backslashes in your JSON (regexes kept as you meant them)"
        );
    }
    let dry = a.flag("dry_run");
    let res = record::record(Some(&root), &proposal, dry)?;
    if res.ok {
        say!(out, "{}", res.text());
    } else {
        say!(err, "{}", res.text());
    }
    if res.ok && !dry {
        cleanup_proposal(src.as_deref());
    }
    Ok(if res.ok { 0 } else { 1 })
}

/// Remove the agent's scratch proposal file once it has been recorded.
fn cleanup_proposal(src: Option<&Path>) {
    let Some(src) = src else {
        return;
    };
    let parent_ok = src
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|n| n == ".torsyn");
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let suffix_ok = src.extension().is_some_and(|e| e == "json") && !name.starts_with('.');
    if parent_ok && name.starts_with("proposal") && suffix_ok {
        let _ = std::fs::remove_file(src);
    }
}

fn cmd_mcp(a: &Args) -> i32 {
    let root = given_root(a);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    mcp::serve(root, &mut stdin.lock(), &mut stdout.lock())
}

fn cmd_remember(a: &Args, out: &mut dyn Write) -> Result<i32> {
    let root = root_of(a);
    let mut lib = Library::load(&root)?;
    let text = a.val("text").unwrap_or("").to_string();
    let mut rule = Rule::new(new_id("r"), text.clone());
    rule.kind = a.val("kind").unwrap_or("fact").to_string();
    rule.status = GUIDANCE.into();
    let imp = a
        .val("importance")
        .and_then(pyjson::parse_py_float)
        .unwrap_or(0.5);
    rule.importance = pyjson::float_value(imp);
    rule.source = pyjson::obj([
        ("quote", Value::String(text)),
        ("at", Value::String(now_iso())),
        ("by", Value::String("manual".into())),
    ]);
    rule.tags = a.list("tag");
    rule.keywords = a.list("keyword");
    let mut triggers = Map::new();
    for (k, dest) in [("paths", "path"), ("commands", "command")] {
        let v = a.list(dest);
        if !v.is_empty() {
            triggers.insert(
                k.into(),
                Value::Array(v.into_iter().map(Value::String).collect()),
            );
        }
    }
    rule.triggers = Value::Object(triggers);
    let shown = match a.val("supersedes").filter(|s| !s.is_empty()) {
        Some(old) => lib.supersede(old, rule)?.clone(),
        None => lib.add(rule).clone(),
    };
    lib.save()?;
    say!(out, "{}", rule_text(&shown));
    Ok(0)
}

fn case_line(c: &checks::CaseResult) -> Result<String> {
    let expect = py_str(key(&c.case, "expect")?);
    let input = pyjson::dumps(key(&c.case, "input")?);
    Ok(format!(
        "expected {expect} got {}: {}",
        c.got,
        pytext::take(&input, 160)
    ))
}

/// Add an enforced rule from a JSON file: {requirement, check, cases, importance?, mode?}.
fn cmd_add_check(a: &Args, out: &mut dyn Write) -> Result<i32> {
    let root = root_of(a);
    let text = pytext::read_text(&pypath::py_path(a.val("file").unwrap_or("")))?;
    let data: Value = serde_json::from_str(&text)?;
    let spec = key(&data, "check")?.clone();
    checks::validate_spec(&spec)?;
    let cases = match pyjson::get(&data, "cases") {
        Some(c) => pyjson::py_list(c)?,
        None => Vec::new(),
    };
    let failed: Vec<checks::CaseResult> = checks::run_cases(&spec, &cases)
        .into_iter()
        .filter(|r| !r.ok)
        .collect();
    if !failed.is_empty() {
        for r in &failed {
            say!(out, "case failed: {}", case_line(r)?);
        }
        return Ok(1);
    }
    let mut lib = Library::load(&root)?;
    let requirement = py_str(key(&data, "requirement")?);
    let mut rule = Rule::new(new_id("r"), requirement.clone());
    rule.status = ACTIVE.into();
    rule.check = Some(spec);
    rule.cases = cases;
    rule.importance = pyjson::float_value(match pyjson::get(&data, "importance") {
        Some(v) => pyjson::py_float(v)?,
        None => 0.5,
    });
    rule.mode = pyjson::get(&data, "mode")
        .map(py_str)
        .unwrap_or_else(|| "block".into());
    rule.rationale = pyjson::get(&data, "rationale")
        .map(py_str)
        .unwrap_or_default();
    rule.source = pyjson::obj([
        ("quote", Value::String(requirement)),
        ("at", Value::String(now_iso())),
        ("by", Value::String("manual".into())),
    ]);
    let shown = lib.add(rule).clone();
    lib.save()?;
    say!(out, "{}", rule_text(&shown));
    Ok(0)
}

fn cmd_list(a: &Args, out: &mut dyn Write) -> Result<i32> {
    let lib = Library::view(project_of(a).as_deref())?;
    let mut rules: Vec<&Rule> = if a.flag("all") {
        lib.rules.iter().collect()
    } else {
        lib.live()
    };
    let empty = rules.is_empty();
    rules.sort_by(|x, y| {
        (!x.enforced()).cmp(&!y.enforced()).then(
            (-x.importance_f64())
                .partial_cmp(&-y.importance_f64())
                .unwrap_or(std::cmp::Ordering::Equal),
        )
    });
    for r in rules {
        say!(out, "{}", rule_text(r));
    }
    if empty {
        say!(out, "no rules yet");
    }
    Ok(0)
}

fn cmd_show(a: &Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32> {
    let lib = Library::view(project_of(a).as_deref())?;
    let id = a.val("id").unwrap_or("");
    let Some(r) = lib.get(id) else {
        say!(err, "no rule {id}");
        return Ok(1);
    };
    say!(
        out,
        "{}",
        pyjson::dumps_opts(&r.to_value(), Some(2), false, false)
    );
    let older = lib.history(&r.id);
    if !older.is_empty() {
        say!(out, "\nolder versions (oldest first):");
        for o in older {
            say!(
                out,
                "  {}  {} to {}  {}",
                o.id,
                first10(&o.valid_from),
                first10(o.invalid_at.as_deref().unwrap_or("")),
                o.requirement
            );
        }
    }
    Ok(0)
}

/// What may need tidying: lessons that ended, facts nobody touched for months, checks that never fired.
fn cmd_review(a: &Args, out: &mut dyn Write) -> Result<i32> {
    let proj = project_of(a);
    let view = Library::view(proj.as_deref())?;
    let mem = Memory::new(proj.as_deref());
    let cfg = hooks::load_config(proj.as_deref());
    let stale = mem.stale(&view, hooks::cfg_float(&cfg, "stale_days", 180.0)?);
    let usage = mem.usage();
    let ended: Vec<&Rule> = view
        .rules
        .iter()
        .filter(|r| {
            r.expired()
                && (r.status == "active" || r.status == "guidance")
                && r.invalid_at.is_none()
        })
        .collect();
    let quiet: Vec<&Rule> = view
        .enforced()
        .into_iter()
        .filter(|r| !usage.contains_key(&r.id))
        .collect();
    if ended.is_empty() && stale.is_empty() && quiet.is_empty() {
        say!(
            out,
            "Nothing to tidy: no ended lessons, no facts untouched for months."
        );
        return Ok(0);
    }
    if !ended.is_empty() {
        say!(
            out,
            "Ended (their end date passed, so they no longer apply):"
        );
        for r in &ended {
            say!(
                out,
                "  {}  ended {}  {}",
                r.id,
                first10(r.expires_at.as_deref().unwrap_or("")),
                r.requirement
            );
        }
    }
    if !stale.is_empty() {
        say!(out, "May be out of date (facts and decisions untouched for months; the agent is told to check them):");
        for (r, age) in &stale {
            say!(out, "  {}  {age} days  {}", r.id, r.requirement);
        }
    }
    if !quiet.is_empty() {
        say!(
            out,
            "Checks that have never fired (fine if the mistake simply stopped happening):"
        );
        for r in &quiet {
            say!(
                out,
                "  {}  since {}  {}",
                r.id,
                first10(&r.created_at),
                r.requirement
            );
        }
    }
    if a.flag("prune") && !ended.is_empty() {
        for r in &ended {
            if let Some(mut lib) = Library::owner(proj.as_deref(), &r.id)? {
                lib.retire(&r.id, "ended", None)?;
                lib.save()?;
            }
        }
        say!(
            out,
            "\nRetired {} ended lesson(s); they stay in the history.",
            ended.len()
        );
    } else if !ended.is_empty() {
        say!(
            out,
            "\n`torsyn review --prune` retires the ended ones (kept in the history)."
        );
    }
    say!(
        out,
        "To drop any other lesson: `torsyn disable <id>`, or tell your agent it is wrong."
    );
    Ok(0)
}

fn cmd_graph(a: &Args, out: &mut dyn Write) -> Result<i32> {
    let dest = a.val("out").filter(|o| !o.is_empty()).map(pypath::py_path);
    let path = crate::graph::write_graph(project_of(a).as_deref(), dest)?;
    say!(out, "Map of your lessons: {}", pypath::display(&path));
    if !a.flag("no_open") {
        crate::graph::open_in_browser(&path);
    }
    Ok(0)
}

fn set_status(a: &Args, status: &str, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32> {
    let Some(mut lib) = owner(a, err)? else {
        return Ok(1);
    };
    let id = a.val("id").unwrap_or("");
    let has_check = lib.get(id).is_some_and(|r| r.check.is_some());
    let status = if status == ACTIVE && !has_check {
        GUIDANCE
    } else {
        status
    };
    let shown = lib.set_status(id, status)?.clone();
    lib.save()?;
    say!(out, "{}", rule_text(&shown));
    Ok(0)
}

fn cmd_mode(a: &Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32> {
    let Some(mut lib) = owner(a, err)? else {
        return Ok(1);
    };
    let mode = a.val("mode").unwrap_or("block").to_string();
    let shown = lib
        .revise(a.val("id").unwrap_or(""), |r| r.mode = mode)?
        .clone();
    say!(out, "{}", rule_text(&shown));
    lib.save()?;
    Ok(0)
}

/// Re-run every enforced rule's stored cases (CI-friendly: non-zero exit on any failure).
fn cmd_test(a: &Args, out: &mut dyn Write) -> Result<i32> {
    let lib = Library::load(&root_of(a))?;
    let mut bad = 0;
    let empty = Value::Object(Map::new());
    for r in lib.enforced() {
        let results = checks::run_cases(r.check.as_ref().unwrap_or(&empty), &r.cases);
        let fails: Vec<&checks::CaseResult> = results.iter().filter(|x| !x.ok).collect();
        say!(
            out,
            "{} {} ({} cases) {}",
            if fails.is_empty() { "ok  " } else { "FAIL" },
            r.id,
            results.len(),
            r.requirement
        );
        for x in &fails {
            say!(out, "     {}", case_line(x)?);
        }
        bad += fails.len();
    }
    Ok(if bad > 0 { 1 } else { 0 })
}

fn cmd_recall(a: &Args, out: &mut dyn Write) -> Result<i32> {
    let root = root_of(a);
    let mut mem = Memory::new(Some(&root));
    let k = a
        .val("k")
        .and_then(pyjson::parse_py_int)
        .unwrap_or(5)
        .max(0) as usize;
    let lib = Library::load(&root)?;
    let hits = mem.recall_simple(&lib, a.val("query").unwrap_or(""), k);
    for h in &hits {
        say!(
            out,
            "{} (rel {})  {}  {}",
            pyjson::fmt_fixed(h.score, 2),
            pyjson::fmt_fixed(h.relevance, 2),
            h.rule.id,
            h.rule.requirement
        );
    }
    if hits.is_empty() {
        say!(out, "nothing relevant");
    }
    Ok(0)
}

fn cmd_log(a: &Args, out: &mut dyn Write) -> Result<i32> {
    let mem = Memory::new(Some(&root_of(a)));
    let n = a.val("n").and_then(pyjson::parse_py_int).unwrap_or(20);
    for e in mem.events(n) {
        say!(
            out,
            "{} {:<5} {} {} {}",
            e.ts,
            e.decision,
            e.rule_id,
            e.tool,
            pytext::take(&e.detail, 100)
        );
    }
    Ok(0)
}

fn cmd_crew(a: &Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32> {
    let proj = project_of(a);
    match a.val("name").filter(|n| !n.trim().is_empty()) {
        None => {
            say!(out, "{}", crate::crew::menu(proj.as_deref()));
            Ok(0)
        }
        Some(name) => match crate::crew::text(name, proj.as_deref()) {
            Some(t) => {
                say!(out, "{t}");
                Ok(0)
            }
            None => {
                say!(
                    err,
                    "No playbook or persona named {name}. `torsyn crew` lists them."
                );
                Ok(1)
            }
        },
    }
}

fn cmd_freeze(a: &Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32> {
    let given = a.val("dir").unwrap_or("");
    let dir = pypath::resolve(&cwd().join(pypath::py_path(given)));
    if !dir.is_dir() {
        say!(err, "{} is not a folder.", pypath::display(&dir));
        return Ok(1);
    }
    let proj = project_of(a);
    let path = crate::immune::freeze(proj.as_deref(), &dir)?;
    say!(
        out,
        "Edits are frozen to {}: the agent's writes outside it are blocked (saved in {}). `torsyn unfreeze` lifts it.",
        pypath::display(&dir),
        pypath::display(&path)
    );
    Ok(0)
}

fn cmd_unfreeze(a: &Args, out: &mut dyn Write) -> Result<i32> {
    let proj = project_of(a);
    if crate::immune::unfreeze(proj.as_deref())? {
        say!(
            out,
            "The freeze is lifted: the agent can edit anywhere again."
        );
    } else {
        say!(out, "Nothing was frozen here.");
    }
    Ok(0)
}

fn cmd_digest(a: &Args, out: &mut dyn Write) -> Result<i32> {
    let root = root_of(a);
    let session = a.val("session");
    if a.flag("done") {
        let Some(sid) = session else {
            say!(
                out,
                "--done needs --session (the id the episode starts with)."
            );
            return Ok(2);
        };
        let end = match a.val("end") {
            None => None,
            Some(v) => match v.trim().parse::<u64>() {
                Ok(n) => Some(n),
                Err(_) => {
                    say!(out, "--end must be a byte offset (a whole number).");
                    return Ok(2);
                }
            },
        };
        match crate::digest::done(&root, sid, end) {
            Ok(Some(at)) => say!(out, "Session {sid} digested to byte {at}."),
            Ok(None) => say!(out, "Nothing new to digest."),
            Err(e) if e.kind == crate::digest::BAD_END => {
                say!(out, "{}", e.msg);
                return Ok(2);
            }
            Err(e) => return Err(e),
        }
        return Ok(0);
    }
    match crate::digest::episode(&root, session, crate::digest::digest_chars(&root))? {
        None => say!(out, "Nothing new to digest."),
        Some(ep) => {
            say!(out, "{}", crate::digest::render(&ep));
            say!(
                out,
                "
When it is handled: torsyn digest --session {} --done --end {}",
                ep.session,
                ep.end
            );
        }
    }
    Ok(0)
}

fn dispatch(a: &Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32> {
    match a.cmd.as_str() {
        "setup" => cmd_setup(a, out),
        "doctor" => cmd_doctor(out),
        "init" => cmd_init(a, out),
        "uninstall" => cmd_uninstall(a, out),
        "hook" => Ok(hooks::run(a.val("event").unwrap_or(""), None)),
        "mcp" => Ok(cmd_mcp(a)),
        "propose" => cmd_propose(a, out, err),
        "remember" => cmd_remember(a, out),
        "add-check" => cmd_add_check(a, out),
        "list" => cmd_list(a, out),
        "show" => cmd_show(a, out, err),
        "enable" => set_status(a, ACTIVE, out, err),
        "disable" => set_status(a, INACTIVE, out, err),
        "mode" => cmd_mode(a, out, err),
        "test" => cmd_test(a, out),
        "recall" => cmd_recall(a, out),
        "review" => cmd_review(a, out),
        "graph" => cmd_graph(a, out),
        "log" => cmd_log(a, out),
        "crew" => cmd_crew(a, out, err),
        "freeze" => cmd_freeze(a, out, err),
        "unfreeze" => cmd_unfreeze(a, out),
        "digest" => cmd_digest(a, out),
        _ => Ok(2),
    }
}

/// Run the CLI with these arguments (without the program name); returns the exit code.
pub fn main_with(argv: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    if argv.first().map(String::as_str) == Some("bench") {
        return crate::bench::main(&argv[1..], out, err);
    }
    let args = match parse(argv) {
        Ok(a) => a,
        Err(Stop::Help(cmd)) => {
            let _ = write!(out, "{}", cli_help::help(&cmd));
            return 0;
        }
        Err(Stop::Version) => {
            say!(out, "torsyn {}", crate::VERSION);
            return 0;
        }
        Err(Stop::Usage(cmd, msg)) => {
            let prog = if cmd.is_empty() {
                "torsyn".to_string()
            } else {
                format!("torsyn {cmd}")
            };
            let _ = writeln!(err, "{}{prog}: error: {msg}", cli_help::usage(&cmd));
            return 2;
        }
    };
    match dispatch(&args, out, err) {
        Ok(code) => code,
        Err(e) => {
            say!(err, "torsyn: {}", e.qualified());
            1
        }
    }
}

/// `torsyn` with the process arguments, on the real stdout/stderr.
pub fn main() -> i32 {
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let code = main_with(&argv, &mut stdout.lock(), &mut stderr.lock());
    let _ = std::io::stdout().flush();
    code
}
