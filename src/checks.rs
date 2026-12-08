//! Deterministic check engine.
//!
//! A check spec decides, for one tool call, whether a rule is violated. It never calls a model,
//! so it is fast enough to run on every PreToolUse event. See docs/design.md for the DSL.
//!
//! Regexes keep Python `re.search` semantics (with `re.MULTILINE`, as v0.5 compiled them) on top of
//! fancy-regex: `\Z` means the very end of the text (Rust's `\z`), `\<` and `\>` are plain characters,
//! and inside a character class `[`, `&&` and `~~` are literal text (Rust would read them as nested
//! classes and set operations). Path globs follow Python's `fnmatch`, case-insensitive on Windows.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use fancy_regex::Regex;
use serde_json::{Map, Value};

use crate::pyjson::{self, get, py_str, truthy};
use crate::pytext;

pub const VIOLATE: &str = "violate";
pub const COMPLY: &str = "comply";
pub const NA: &str = "na";

pub const FIELDS: [&str; 5] = ["command", "content", "old_content", "file_path", "any"];
pub const MAX_PATTERN: usize = 500;
pub const MAX_INPUT: usize = 200_000;

/// The check spec is malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckSpecError(pub String);

impl fmt::Display for CheckSpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CheckSpecError {}

impl From<CheckSpecError> for crate::error::Error {
    fn from(e: CheckSpecError) -> Self {
        crate::error::Error::new("CheckSpecError", e.0)
    }
}

// ---------------------------------------------------------------- regexes

/// Python `re` pattern text -> fancy-regex pattern text with the same meaning.
pub fn translate_regex(p: &str) -> String {
    let mut out = String::with_capacity(p.len() + 8);
    let chars: Vec<char> = p.chars().collect();
    let mut i = 0;
    let mut in_class = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            match chars.get(i + 1) {
                None => out.push('\\'),
                Some(&n) => {
                    if !in_class && n == 'Z' {
                        out.push_str("\\z");
                    } else if !in_class && (n == '<' || n == '>') {
                        out.push(n);
                    } else {
                        out.push('\\');
                        out.push(n);
                    }
                }
            }
            i += 2;
            continue;
        }
        if in_class {
            match c {
                ']' => {
                    in_class = false;
                    out.push(']');
                }
                '[' => out.push_str("\\["),
                '&' => out.push_str("\\&"),
                '~' => out.push_str("\\~"),
                c => out.push(c),
            }
            i += 1;
            continue;
        }
        if c == '[' {
            in_class = true;
            out.push('[');
            i += 1;
            if chars.get(i) == Some(&'^') {
                out.push('^');
                i += 1;
            }
            if chars.get(i) == Some(&']') {
                out.push_str("\\]");
                i += 1;
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

type Compiled = std::result::Result<Rc<Regex>, CheckSpecError>;

thread_local! {
    static CACHE: RefCell<HashMap<String, Compiled>> = RefCell::new(HashMap::new());
}

/// Compile a check regex (Python syntax, MULTILINE), cached.
pub fn compile(pattern: &str) -> Compiled {
    if let Some(hit) = CACHE.with(|c| c.borrow().get(pattern).cloned()) {
        return hit;
    }
    let res: Compiled = if pytext::len(pattern) > MAX_PATTERN {
        Err(CheckSpecError(format!(
            "regex longer than {MAX_PATTERN} chars"
        )))
    } else {
        Regex::new(&format!("(?m){}", translate_regex(pattern)))
            .map(Rc::new)
            .map_err(|e| {
                CheckSpecError(format!(
                    "bad regex (as received, after JSON decoding): {pattern}  -> {e}"
                ))
            })
    };
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= 1024 {
            c.clear();
        }
        c.insert(pattern.to_string(), res.clone());
    });
    res
}

/// `re.search` that never errors: a pattern that runs out of backtracking budget does not match.
pub fn search(re: &Regex, text: &str) -> bool {
    re.is_match(text).unwrap_or(false)
}

// ---------------------------------------------------------------- fields

/// Torsyn's virtual fields for one tool call, in FIELDS order. A field the call doesn't carry is None.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fields(pub [Option<String>; 5]);

impl Fields {
    pub fn get(&self, field: &str) -> Option<&str> {
        FIELDS
            .iter()
            .position(|f| *f == field)
            .and_then(|i| self.0[i].as_deref())
    }
    fn set(&mut self, field: &str, v: String) {
        if let Some(i) = FIELDS.iter().position(|f| *f == field) {
            self.0[i] = Some(v);
        }
    }
}

fn get_str_or(ti: &Map<String, Value>, key: &str) -> String {
    match ti.get(key) {
        Some(v) if truthy(v) => py_str(v),
        _ => String::new(),
    }
}

/// Map a harness tool call onto Torsyn's virtual fields. A field the call doesn't carry is None and
/// no regex is tested against it (a Bash call has no file_path; matching it as "" would let a negative
/// lookahead in `unless` silently exempt every Bash call).
pub fn extract_fields(tool_name: &str, tool_input: &Value) -> Fields {
    let empty = Map::new();
    let ti = tool_input.as_object().unwrap_or(&empty);
    let mut f = Fields::default();
    let present = |k: &str| ti.get(k).is_some_and(|v| !v.is_null());
    if present("file_path") || present("path") {
        let v = match ti.get("file_path") {
            Some(v) if truthy(v) => py_str(v),
            _ => get_str_or(ti, "path"),
        };
        f.set("file_path", v);
    }
    match tool_name {
        "Bash" => f.set("command", get_str_or(ti, "command")),
        "Write" => f.set("content", get_str_or(ti, "content")),
        "Edit" => {
            f.set("content", get_str_or(ti, "new_string"));
            f.set("old_content", get_str_or(ti, "old_string"));
        }
        "MultiEdit" => {
            let edits: Vec<&Map<String, Value>> = match ti.get("edits") {
                Some(Value::Array(a)) => a.iter().filter_map(Value::as_object).collect(),
                _ => Vec::new(),
            };
            f.set(
                "content",
                edits
                    .iter()
                    .map(|e| get_str_or(e, "new_string"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            f.set(
                "old_content",
                edits
                    .iter()
                    .map(|e| get_str_or(e, "old_string"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        _ => {
            if ti.contains_key("content") || ti.contains_key("new_string") {
                let v = match ti.get("content") {
                    Some(v) if truthy(v) => py_str(v),
                    _ => get_str_or(ti, "new_string"),
                };
                f.set("content", v);
            }
            if ti.contains_key("command") {
                f.set("command", get_str_or(ti, "command"));
            }
        }
    }
    f.set(
        "any",
        pyjson::dumps_opts(&Value::Object(ti.clone()), None, false, true),
    );
    for v in f.0.iter_mut().flatten() {
        if v.len() > MAX_INPUT {
            *v = pytext::take(v, MAX_INPUT).to_string();
        }
    }
    f
}

// ---------------------------------------------------------------- globs (fnmatch)

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Star,
    Any,
    Lit(char),
    Class {
        neg: bool,
        singles: Vec<char>,
        ranges: Vec<(char, char)>,
    },
}

impl Tok {
    fn matches(&self, c: char) -> bool {
        match self {
            Tok::Star | Tok::Any => true,
            Tok::Lit(l) => *l == c,
            Tok::Class {
                neg,
                singles,
                ranges,
            } => {
                let hit = singles.contains(&c) || ranges.iter().any(|(a, b)| *a <= c && c <= *b);
                hit != *neg
            }
        }
    }
}

fn parse_class(stuff: &[char]) -> Tok {
    let neg = stuff.first() == Some(&'!');
    // chunks split on range hyphens, as fnmatch.translate does
    let start = if neg { 1 } else { 0 };
    let body = &stuff[start..];
    let mut chunks: Vec<Vec<char>> = Vec::new();
    let mut i = 0usize;
    let mut k = 1usize;
    loop {
        let found = (k..body.len()).find(|&x| body[x] == '-');
        match found {
            None => break,
            Some(pos) => {
                chunks.push(body[i..pos].to_vec());
                i = pos + 1;
                k = pos + 3;
            }
        }
    }
    let last = body[i.min(body.len())..].to_vec();
    if !last.is_empty() {
        chunks.push(last);
    } else if let Some(prev) = chunks.last_mut() {
        prev.push('-');
    }
    // remove empty (reversed) ranges
    let mut idx = chunks.len();
    while idx > 1 {
        idx -= 1;
        let (a, b) = (
            chunks[idx - 1].last().copied(),
            chunks[idx].first().copied(),
        );
        if let (Some(a), Some(b)) = (a, b) {
            if a > b {
                let mut merged = chunks[idx - 1][..chunks[idx - 1].len() - 1].to_vec();
                merged.extend_from_slice(&chunks[idx][1..]);
                chunks[idx - 1] = merged;
                chunks.remove(idx);
            }
        }
    }
    let mut singles = Vec::new();
    let mut ranges = Vec::new();
    let mut pending_end: Option<char> = None;
    for (m, chunk) in chunks.iter().enumerate() {
        for (j, &c) in chunk.iter().enumerate() {
            if j == 0 {
                if let Some(a) = pending_end.take() {
                    ranges.push((a, c));
                    continue;
                }
            }
            if j == chunk.len() - 1
                && m + 1 < chunks.len()
                && !(j == 0 && m > 0 && chunk.len() == 1)
            {
                pending_end = Some(c);
            } else {
                singles.push(c);
            }
        }
    }
    if let Some(a) = pending_end {
        singles.push(a);
        singles.push('-');
    }
    Tok::Class {
        neg,
        singles,
        ranges,
    }
}

fn translate_glob(pat: &str) -> Vec<Tok> {
    let p: Vec<char> = pat.chars().collect();
    let n = p.len();
    let mut out: Vec<Tok> = Vec::new();
    let mut i = 0;
    while i < n {
        let c = p[i];
        i += 1;
        match c {
            '*' => {
                if out.last() != Some(&Tok::Star) {
                    out.push(Tok::Star);
                }
            }
            '?' => out.push(Tok::Any),
            '[' => {
                let mut j = i;
                if j < n && p[j] == '!' {
                    j += 1;
                }
                if j < n && p[j] == ']' {
                    j += 1;
                }
                while j < n && p[j] != ']' {
                    j += 1;
                }
                if j >= n {
                    out.push(Tok::Lit('['));
                } else {
                    let stuff = &p[i..j];
                    i = j + 1;
                    out.push(parse_class(stuff));
                }
            }
            c => out.push(Tok::Lit(c)),
        }
    }
    out
}

fn glob_full_match(toks: &[Tok], s: &[char]) -> bool {
    let (mut ti, mut si) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if ti < toks.len() {
            if toks[ti] == Tok::Star {
                star = Some((ti, si));
                ti += 1;
                continue;
            }
            if toks[ti].matches(s[si]) {
                ti += 1;
                si += 1;
                continue;
            }
        }
        match star {
            Some((st, ss)) => {
                ti = st + 1;
                si = ss + 1;
                star = Some((st, ss + 1));
            }
            None => return false,
        }
    }
    while ti < toks.len() && toks[ti] == Tok::Star {
        ti += 1;
    }
    ti == toks.len()
}

/// `fnmatch.fnmatch(name, pat)` (os.path.normcase on both: case-insensitive on Windows).
pub fn fnmatch(name: &str, pat: &str) -> bool {
    let (name, pat) = if cfg!(windows) {
        (name.to_lowercase(), pat.to_lowercase())
    } else {
        (name.to_string(), pat.to_string())
    };
    let s: Vec<char> = name.chars().collect();
    glob_full_match(&translate_glob(&pat), &s)
}

fn norm_path(p: &str) -> String {
    p.replace('\\', "/")
}

/// Does `path` match any of `globs`? "**/" means zero or more dirs ("src/**/*.py" matches "src/x.py",
/// "**/x" matches "x"); the "*/" prefix also lets relative globs match absolute paths.
pub fn path_matches(path: &str, globs: &[String]) -> bool {
    path_matches_prepared(&norm_path(path), &glob_candidates(globs))
}

/// The patterns `path_matches` tries for each glob (the glob, its "**/"-stripped and "/**/"-collapsed
/// forms, each also with the "*/" prefix). Compute once per glob list, then call
/// `path_matches_prepared` for many paths.
pub fn glob_candidates(globs: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for g in globs {
        let g = norm_path(g);
        let a = g.strip_prefix("**/").unwrap_or(&g).to_string();
        let b = g.replace("/**/", "/");
        for cand in [g, a, b] {
            out.push(format!("*/{cand}"));
            out.push(cand);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// `path_matches` with a path already normalized by `normalize_path` and globs from `glob_candidates`.
pub fn path_matches_prepared(path: &str, candidates: &[String]) -> bool {
    candidates.iter().any(|c| fnmatch(path, c))
}

/// Backslashes to slashes, as `path_matches` does before matching.
pub fn normalize_path(p: &str) -> String {
    norm_path(p)
}

// ---------------------------------------------------------------- evaluation

fn entry_list(v: Option<&Value>) -> std::result::Result<Vec<Value>, CheckSpecError> {
    match v {
        Some(x) if truthy(x) => pyjson::py_list(x).map_err(|e| CheckSpecError(e.msg)),
        _ => Ok(Vec::new()),
    }
}

fn regex_of(e: &Value) -> std::result::Result<&str, CheckSpecError> {
    match get(e, "regex") {
        Some(Value::String(s)) => Ok(s),
        Some(_) => Err(CheckSpecError(
            "first argument must be string or compiled pattern".into(),
        )),
        None => Err(CheckSpecError(
            "each match/unless entry needs a regex".into(),
        )),
    }
}

fn field_of(e: &Value) -> std::result::Result<String, CheckSpecError> {
    if !e.is_object() {
        return Err(CheckSpecError(
            "each match/unless entry needs a regex".into(),
        ));
    }
    match get(e, "field") {
        None => Ok("any".into()),
        Some(Value::String(s)) if FIELDS.contains(&s.as_str()) => Ok(s.clone()),
        Some(other) => Err(CheckSpecError(format!(
            "unknown field {}",
            pyjson::repr(other)
        ))),
    }
}

fn any_hit(entries: &[Value], fields: &Fields) -> std::result::Result<bool, CheckSpecError> {
    for e in entries {
        let field = field_of(e)?;
        let Some(value) = fields.get(&field) else {
            continue;
        };
        let re = compile(regex_of(e)?)?;
        if search(&re, value) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Raise CheckSpecError if the spec can't be evaluated.
pub fn validate_spec(spec: &Value) -> std::result::Result<(), CheckSpecError> {
    if !spec.is_object() {
        return Err(CheckSpecError("spec must be an object".into()));
    }
    match get(spec, "tools") {
        Some(Value::Array(a)) if !a.is_empty() => {}
        _ => return Err(CheckSpecError("spec.tools must be a non-empty list".into())),
    }
    let mut entries = match get(spec, "match") {
        Some(Value::Array(a)) if !a.is_empty() => a.clone(),
        _ => return Err(CheckSpecError("spec.match must be a non-empty list".into())),
    };
    entries.extend(entry_list(get(spec, "unless"))?);
    for e in &entries {
        if !e.is_object() || get(e, "regex").is_none() {
            return Err(CheckSpecError(
                "each match/unless entry needs a regex".into(),
            ));
        }
        let field = get(e, "field")
            .cloned()
            .unwrap_or(Value::String("any".into()));
        if !field.as_str().is_some_and(|f| FIELDS.contains(&f)) {
            let shown = get(e, "field").cloned().unwrap_or(Value::Null);
            return Err(CheckSpecError(format!(
                "unknown field {}",
                pyjson::repr(&shown)
            )));
        }
        compile(regex_of(e)?)?;
    }
    if let Some(when) = get(spec, "when").filter(|w| truthy(w)) {
        if let Some(pg) = get(when, "path_glob") {
            if !pg.is_array() {
                return Err(CheckSpecError("when.path_glob must be a list".into()));
            }
        }
    }
    Ok(())
}

fn tool_listed(tools: Option<&Value>, tool: &str) -> bool {
    match tools {
        Some(Value::Array(a)) => a.iter().any(|t| t.as_str() == Some(tool)),
        Some(Value::String(s)) => s.contains(tool),
        Some(Value::Object(m)) => m.contains_key(tool),
        _ => false,
    }
}

/// The path globs of a spec (`when.path_glob`).
pub fn spec_globs(spec: &Value) -> Vec<String> {
    let when = get(spec, "when").filter(|w| truthy(w));
    match when.and_then(|w| get(w, "path_glob")).filter(|g| truthy(g)) {
        Some(g) => pyjson::py_list(g)
            .unwrap_or_default()
            .iter()
            .map(py_str)
            .collect(),
        None => Vec::new(),
    }
}

/// Return VIOLATE, COMPLY or NA for one tool call.
pub fn evaluate(
    spec: &Value,
    tool_name: &str,
    tool_input: &Value,
) -> std::result::Result<&'static str, CheckSpecError> {
    if !tool_listed(get(spec, "tools"), tool_name) {
        return Ok(NA);
    }
    let fields = extract_fields(tool_name, tool_input);
    let globs = spec_globs(spec);
    if !globs.is_empty() && !path_matches(fields.get("file_path").unwrap_or(""), &globs) {
        return Ok(NA);
    }
    let matches = match get(spec, "match") {
        Some(m) => entry_list(Some(m))?,
        None => return Err(CheckSpecError("spec.match must be a non-empty list".into())),
    };
    if !any_hit(&matches, &fields)? {
        return Ok(COMPLY);
    }
    if any_hit(&entry_list(get(spec, "unless"))?, &fields)? {
        return Ok(COMPLY);
    }
    Ok(VIOLATE)
}

#[derive(Debug, Clone)]
pub struct CaseResult {
    pub case: Value,
    pub got: String,
    pub ok: bool,
}

pub fn run_cases(spec: &Value, cases: &[Value]) -> Vec<CaseResult> {
    let empty = Value::Object(Map::new());
    cases
        .iter()
        .map(|c| {
            let tool = get(c, "tool").and_then(Value::as_str).unwrap_or("");
            let input = get(c, "input").filter(|v| truthy(v)).unwrap_or(&empty);
            let got = match evaluate(spec, tool, input) {
                Ok(g) => g.to_string(),
                Err(e) => format!("error: {e}"),
            };
            let expect = get(c, "expect");
            let ok = if expect.and_then(Value::as_str) == Some(VIOLATE) || got.starts_with("error")
            {
                expect.and_then(Value::as_str) == Some(got.as_str())
            } else {
                // "comply", "na" and "ok" all mean "must not fire"; agents found the distinction pure busywork
                got == COMPLY || got == NA
            };
            CaseResult {
                case: c.clone(),
                got,
                ok,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnmatch_like_python() {
        assert!(fnmatch("src/app/x.py", "src/*.py"));
        assert!(fnmatch("a", "[!b]"));
        assert!(!fnmatch("b", "[!b]"));
        assert!(fnmatch("c", "[a-c]"));
        assert!(fnmatch("-", "[a-]"));
        assert!(fnmatch("[x", "[x"));
        assert!(fnmatch("]", "[]]"));
        assert!(!fnmatch("x.py", "*.pyc"));
    }

    #[test]
    fn python_regex_dialect() {
        let re = compile(r"foo\Z").unwrap();
        assert!(search(&re, "a foo"));
        assert!(!search(&re, "foo\n"));
        assert!(search(&compile(r"[[]x").unwrap(), "[x"));
        assert!(search(&compile(r"\<a\>").unwrap(), "<a>"));
        assert!(search(&compile(r"[a&&b]").unwrap(), "&"));
        assert!(search(&compile(r"^b$").unwrap(), "a\nb\nc"));
        assert!(search(&compile(r"x{").unwrap(), "x{"));
        assert!(search(&compile(r"[]a]").unwrap(), "]"));
    }
}
