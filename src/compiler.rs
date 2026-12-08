//! The model-free half of v0.5's compiler: lenient parsing of an agent's proposal, the stored form of a
//! check and its cases, mechanical validation (cases through the real checker), lint warnings, and
//! writing a validated proposal into a library. (The headless model pipeline is not part of 1.0.)

use std::collections::BTreeMap;

use fancy_regex::Regex;
use serde_json::{Map, Value};

use crate::checks;
use crate::error::{Error, Result};
use crate::library::{new_id, now_iso, Library, Link, Rule, ACTIVE, GUIDANCE};
use crate::pyjson::{self, get, py_str, repr_str, truthy};
use crate::pytext;

pub const NO_OP_DECISIONS: [&str; 3] = ["temporary", "reject", "unclear"];

// ---------------------------------------------------------------- lenient JSON

const JSON_ESCAPES: &str = "\"\\/bfnrtu";

/// Double every backslash that does not start a valid JSON escape (agents and shells often deliver
/// "\s" with one backslash, which is invalid JSON).
pub fn repair_json_escapes(raw: &str) -> String {
    let c: Vec<char> = raw.chars().collect();
    let n = c.len();
    let mut out = String::with_capacity(raw.len() + 8);
    let mut i = 0;
    while i < n {
        let ch = c[i];
        if ch != '\\' {
            out.push(ch);
            i += 1;
            continue;
        }
        let nxt = c.get(i + 1).copied();
        let hex4 = i + 6 <= n && c[i + 2..i + 6].iter().all(|h| h.is_ascii_hexdigit());
        if nxt == Some('u') && hex4 {
            out.extend(&c[i..i + 6]);
            i += 6;
        } else if let Some(x) = nxt.filter(|x| JSON_ESCAPES.contains(*x) && *x != 'u') {
            out.push(ch);
            out.push(x);
            i += 2;
        } else {
            out.push_str("\\\\");
            i += 1;
        }
    }
    out
}

/// A single-escaped \b or \f in JSON silently decodes to a control character; in a regex the author
/// meant the regex escape. Restore it (control chars never belong in these regexes).
pub fn fix_regex_controls(obj: &Value) -> Value {
    match obj {
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| {
                    let nv = match (k.as_str(), v) {
                        ("regex", Value::String(s)) => {
                            Value::String(s.replace('\u{8}', "\\b").replace('\u{c}', "\\f"))
                        }
                        _ => fix_regex_controls(v),
                    };
                    (k.clone(), nv)
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(fix_regex_controls).collect()),
        other => other.clone(),
    }
}

fn starts_at(c: &[char], i: usize, pat: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    i + p.len() <= c.len() && c[i..i + p.len()] == p[..]
}

fn find_from(c: &[char], from: usize, pat: &str) -> Option<usize> {
    (from..c.len()).find(|&j| starts_at(c, j, pat))
}

/// True if the next thing after position j, skipping whitespace and comments, closes an object/array.
fn closes_next(c: &[char], mut j: usize) -> bool {
    let n = c.len();
    while j < n {
        if pytext::is_space(c[j]) {
            j += 1;
        } else if starts_at(c, j, "//") {
            j = find_from(c, j, "\n").unwrap_or(n);
        } else if starts_at(c, j, "/*") {
            j = find_from(c, j + 2, "*/").map(|k| k + 2).unwrap_or(n);
        } else {
            return c[j] == '}' || c[j] == ']';
        }
    }
    false
}

/// Remove // and /* */ comments and trailing commas outside strings (agents copy the commented template).
pub fn strip_json_comments(raw: &str) -> String {
    let c: Vec<char> = raw.chars().collect();
    let n = c.len();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    let mut in_str = false;
    while i < n {
        let ch = c[i];
        if in_str {
            out.push(ch);
            if ch == '\\' && i + 1 < n {
                out.push(c[i + 1]);
                i += 2;
                continue;
            }
            if ch == '"' {
                in_str = false;
            }
            i += 1;
        } else if ch == '"' {
            in_str = true;
            out.push(ch);
            i += 1;
        } else if starts_at(&c, i, "//") {
            i = find_from(&c, i, "\n").unwrap_or(n);
        } else if starts_at(&c, i, "/*") {
            i = find_from(&c, i + 2, "*/").map(|j| j + 2).unwrap_or(n);
        } else if ch == ',' && closes_next(&c, i + 1) {
            i += 1; // trailing comma, outside any string (inside one it is regex text: {12,})
        } else {
            out.push(ch);
            i += 1;
        }
    }
    out
}

/// Parse an agent's proposal leniently. Returns (proposal, repaired).
pub fn loads_proposal(raw: &str) -> std::result::Result<(Value, bool), String> {
    let raw = strip_json_comments(raw);
    let mut repaired = false;
    let data: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(first) => match serde_json::from_str(&repair_json_escapes(&raw)) {
            Ok(v) => {
                repaired = true;
                v
            }
            Err(_) => {
                let (line, col) = (first.line(), first.column());
                let pos = char_pos(&raw, line, col);
                let chars: Vec<char> = raw.chars().collect();
                let lo = pos.saturating_sub(40);
                let hi = (pos + 40).min(chars.len());
                let near: String = chars[lo.min(hi)..hi].iter().collect();
                let msg = first.to_string();
                let msg = msg.split(" at line ").next().unwrap_or(&msg).to_string();
                return Err(format!(
                    "invalid JSON at line {line} col {col}: {msg}. Near: {}",
                    repr_str(&near)
                ));
            }
        },
    };
    if !data.is_object() {
        return Err("proposal must be a JSON object".into());
    }
    Ok((fix_regex_controls(&data), repaired))
}

fn char_pos(text: &str, line: usize, col: usize) -> usize {
    let mut pos = 0;
    for (i, l) in text.split('\n').enumerate() {
        if i + 1 == line {
            return pos + col.saturating_sub(1).min(l.chars().count());
        }
        pos += l.chars().count() + 1;
    }
    pos
}

// ---------------------------------------------------------------- the stored form

/// A case as written by the agent -> (tool, tool input) as the checker sees it.
pub fn case_to_input(case: &Value) -> (Value, Value) {
    let tool = get(case, "tool")
        .cloned()
        .unwrap_or(Value::String(String::new()));
    if let Some(input @ Value::Object(_)) = get(case, "input") {
        return (tool, input.clone());
    }
    let field = |k: &str| {
        get(case, k)
            .cloned()
            .unwrap_or(Value::String(String::new()))
    };
    let o = |pairs: Vec<(&'static str, Value)>| pyjson::obj(pairs);
    let input = match tool.as_str() {
        Some("Bash") => o(vec![("command", field("command"))]),
        Some("Write") => o(vec![
            ("file_path", field("file_path")),
            ("content", field("content")),
        ]),
        Some("Edit") => o(vec![
            ("file_path", field("file_path")),
            ("old_string", Value::String(String::new())),
            ("new_string", field("content")),
        ]),
        Some("MultiEdit") => o(vec![
            ("file_path", field("file_path")),
            (
                "edits",
                Value::Array(vec![pyjson::obj([
                    ("old_string", Value::String(String::new())),
                    ("new_string", field("content")),
                ])]),
            ),
        ]),
        _ => {
            let mut m = Map::new();
            if let Some(obj) = case.as_object() {
                for (k, v) in obj {
                    if !matches!(k.as_str(), "tool" | "expect" | "why") {
                        m.insert(k.clone(), v.clone());
                    }
                }
            }
            Value::Object(m)
        }
    };
    (tool, input)
}

fn list_of(v: Option<&Value>) -> Result<Vec<Value>> {
    match v {
        Some(x) if truthy(x) => pyjson::py_list(x),
        _ => Ok(Vec::new()),
    }
}

/// The check exactly as it is stored and run.
pub fn to_spec(check: &Value) -> Result<Value> {
    let mut spec = Map::new();
    spec.insert("tools".into(), Value::Array(list_of(get(check, "tools"))?));
    spec.insert("match".into(), Value::Array(list_of(get(check, "match"))?));
    spec.insert(
        "unless".into(),
        Value::Array(list_of(get(check, "unless"))?),
    );
    spec.insert(
        "message".into(),
        get(check, "message")
            .cloned()
            .unwrap_or(Value::String(String::new())),
    );
    let globs = match get(check, "path_glob").filter(|g| truthy(g)) {
        Some(g) => Some(g.clone()),
        None => get(check, "when")
            .filter(|w| truthy(w))
            .and_then(|w| get(w, "path_glob"))
            .cloned(),
    };
    if let Some(g) = globs.filter(truthy) {
        let list = match g {
            Value::String(_) => vec![g],
            other => pyjson::py_list(&other)?,
        };
        spec.insert(
            "when".into(),
            pyjson::obj([("path_glob", Value::Array(list))]),
        );
    }
    Ok(Value::Object(spec))
}

fn join_str(v: Option<&Value>) -> String {
    match v {
        Some(x) if truthy(x) => pyjson::py_list(x)
            .unwrap_or_default()
            .iter()
            .map(py_str)
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    }
}

/// The check exactly as stored, so an agent sees what actually runs.
pub fn describe_check(spec: &Value) -> String {
    let mut lines = vec![format!("tools: {}", join_str(get(spec, "tools")))];
    let globs = get(spec, "when")
        .filter(|w| truthy(w))
        .and_then(|w| get(w, "path_glob"))
        .filter(|g| truthy(g));
    if globs.is_some() {
        lines.push(format!("only files: {}", join_str(globs)));
    }
    for (key, label) in [("match", "fires if"), ("unless", "allowed if")] {
        for m in list_of(get(spec, key)).unwrap_or_default() {
            let field = get(&m, "field").cloned().unwrap_or(Value::Null);
            let regex = get(&m, "regex").cloned().unwrap_or(Value::Null);
            lines.push(format!("{label} {} =~ {}", py_str(&field), py_str(&regex)));
        }
    }
    lines.join("\n      ")
}

/// describe_check, failing where Python's would (the map then shows the raw check instead).
pub fn describe_check_strict(spec: &Value) -> Option<String> {
    let obj = spec.as_object()?;
    let all_str = |v: Option<&Value>| match v {
        Some(x) if truthy(x) => pyjson::py_list(x)
            .map(|l| l.iter().all(Value::is_string))
            .unwrap_or(false),
        _ => true,
    };
    if !all_str(obj.get("tools")) {
        return None;
    }
    if let Some(w) = obj.get("when").filter(|w| truthy(w)) {
        if !w.is_object() || !all_str(get(w, "path_glob")) {
            return None;
        }
    }
    for key in ["match", "unless"] {
        if let Some(x) = obj.get(key).filter(|x| truthy(x)) {
            if !pyjson::py_list(x).ok()?.iter().all(Value::is_object) {
                return None;
            }
        }
    }
    Some(describe_check(spec))
}

fn lint_regexes() -> Option<&'static (Regex, Regex, Regex)> {
    static RX: std::sync::OnceLock<Option<(Regex, Regex, Regex)>> = std::sync::OnceLock::new();
    RX.get_or_init(|| {
        Some((
            Regex::new(r"(?<!\\)[\^$]").ok()?,
            Regex::new(r"\[(?:\\.|[^\]\\])*\]").ok()?,
            Regex::new(r"\(\?[a-zA-Z]*m[a-zA-Z]*[:)]").ok()?,
        ))
    })
    .as_ref()
}

pub const MULTILINE_FIELDS: [&str; 3] = ["content", "old_content", "any"];

/// Legal checks that probably don't do what the agent meant. Shown, never blocking.
pub fn lint_warnings(rule: &Value) -> Vec<String> {
    let Some(check) = get(rule, "check").filter(|c| c.is_object()) else {
        return Vec::new();
    };
    let Ok(spec) = to_spec(check) else {
        return Vec::new();
    };
    let Some((anchor, char_class, multiline_flag)) = lint_regexes() else {
        return Vec::new();
    };
    let mut warns = Vec::new();
    for key in ["match", "unless"] {
        for m in list_of(get(&spec, key)).unwrap_or_default() {
            let rx = py_str(get(&m, "regex").unwrap_or(&Value::String(String::new())));
            let field = get(&m, "field").and_then(Value::as_str).map(str::to_string);
            let multi = field
                .as_deref()
                .is_some_and(|f| MULTILINE_FIELDS.contains(&f));
            let outside_classes = char_class.replace_all(&rx, "").into_owned(); // [$^] are literals there
            let f = field.clone().unwrap_or_else(|| "None".into());
            if multi
                && anchor.is_match(&outside_classes).unwrap_or(false)
                && !multiline_flag.is_match(&rx).unwrap_or(false)
            {
                warns.push(format!(
                    "{key} {f}: {} uses ^ or $, which anchor the start/end of the WHOLE text; add (?m) to anchor each line",
                    repr_str(&rx)
                ));
            }
            if key == "unless" && multi {
                warns.push(format!(
                    "unless {f}: one allowed pattern anywhere in the file/edit exempts all of it"
                ));
            }
        }
    }
    warns
}

pub fn case_summary(rule: &Value) -> String {
    let cases = list_of(get(rule, "cases")).unwrap_or_default();
    let v = cases
        .iter()
        .filter(|c| get(c, "expect").and_then(Value::as_str) == Some(checks::VIOLATE))
        .count();
    format!(
        "{} cases passed ({v} violate, {} ok)",
        cases.len(),
        cases.len() - v
    )
}

pub fn stored_cases(cases: &[Value]) -> Vec<Value> {
    cases
        .iter()
        .map(|c| {
            let (tool, ti) = case_to_input(c);
            pyjson::obj([
                ("tool", tool),
                ("input", ti),
                ("expect", get(c, "expect").cloned().unwrap_or(Value::Null)),
                (
                    "why",
                    get(c, "why")
                        .cloned()
                        .unwrap_or(Value::String(String::new())),
                ),
            ])
        })
        .collect()
}

/// Problems found by running the cases through the real checker.
pub fn mechanical_problems(rule: &Value) -> Result<Vec<String>> {
    let Some(check) = get(rule, "check").filter(|c| c.is_object()) else {
        return Ok(vec![
            "enforceable rule has no check (omit enforceable or add a check)".into(),
        ]);
    };
    let spec = to_spec(check)?;
    if let Err(e) = checks::validate_spec(&spec) {
        return Ok(vec![format!("check spec invalid: {e}")]);
    }
    let cases = list_of(get(rule, "cases"))?;
    let expects: Vec<Option<&str>> = cases
        .iter()
        .map(|c| get(c, "expect").and_then(Value::as_str))
        .collect();
    // A check must be shown to fire (>=2 violate) and to stay quiet (>=2 comply-or-na).
    let violate = expects
        .iter()
        .filter(|e| **e == Some(checks::VIOLATE))
        .count();
    let quiet = expects
        .iter()
        .filter(|e| matches!(e, Some("comply") | Some("na") | Some("ok")))
        .count();
    let mut problems = Vec::new();
    if violate < 2 || quiet < 2 {
        problems.push(format!(
            "need at least 2 \"violate\" cases and 2 \"ok\" cases (must not fire); got {violate} violate, {quiet} ok"
        ));
    }
    let mut failed = false;
    for res in checks::run_cases(&spec, &stored_cases(&cases)) {
        if !res.ok {
            failed = true;
            let c = &res.case;
            let input = pyjson::dumps_utf8(get(c, "input").unwrap_or(&Value::Null));
            problems.push(format!(
                "case {} {} expected {} but checker said {}",
                py_str(get(c, "tool").unwrap_or(&Value::Null)),
                pytext::take(&input, 200),
                py_str(get(c, "expect").unwrap_or(&Value::Null)),
                res.got
            ));
        }
    }
    if failed {
        problems.push(format!(
            "check as stored (Python re.search on the raw text): {}",
            describe_check(&spec)
        ));
    }
    Ok(problems)
}

pub fn wants_check(r: &Value) -> bool {
    let enforceable = match get(r, "enforceable") {
        Some(v) => truthy(v),
        None => get(r, "check").is_some_and(|c| !c.is_null()),
    };
    let kind_is_rule = match get(r, "kind") {
        Some(k) => k.as_str() == Some("rule"),
        None => true,
    };
    enforceable && kind_is_rule
}

/// Problems per rule index for every rule that wants a check. Empty = all valid.
pub fn validate_proposal(proposal: &Value) -> Result<BTreeMap<usize, Vec<String>>> {
    let mut problems = BTreeMap::new();
    for (i, r) in list_of(get(proposal, "rules"))?.iter().enumerate() {
        if !wants_check(r) {
            continue;
        }
        let probs = mechanical_problems(r)?;
        if !probs.is_empty() {
            problems.insert(i, probs);
        }
    }
    Ok(problems)
}

#[derive(Debug, Clone, Default)]
pub struct CompileResult {
    pub decision: String,
    pub reason: String,
    pub added: Vec<Rule>,
    pub superseded: Vec<String>,
    pub rounds: usize,
    pub problems: Vec<String>,
}

fn text_or(v: Option<&Value>, default: &str) -> String {
    match v {
        None | Some(Value::Null) => default.to_string(),
        Some(x) => py_str(x),
    }
}

/// Write a (validated) proposal into the library. Rules whose check failed become guidance.
pub fn apply_proposal(
    proposal: &Value,
    lib: &mut Library,
    correction: &str,
    problems_by_rule: &BTreeMap<usize, Vec<String>>,
    by: &str,
) -> Result<CompileResult> {
    let mut result = CompileResult {
        decision: text_or(get(proposal, "decision"), "add"),
        reason: text_or(get(proposal, "reason"), ""),
        ..Default::default()
    };
    if NO_OP_DECISIONS.contains(&result.decision.as_str()) {
        return Ok(result);
    }
    let source = pyjson::obj([
        (
            "quote",
            Value::String(pytext::take(correction, 2000).to_string()),
        ),
        ("at", Value::String(now_iso())),
        ("by", Value::String(by.to_string())),
    ]);
    let mut new_rules: Vec<Rule> = Vec::new();
    for (i, r) in list_of(get(proposal, "rules"))?.iter().enumerate() {
        let enforce = wants_check(r) && !problems_by_rule.contains_key(&i);
        let requirement = match get(r, "requirement") {
            Some(v) => py_str(v),
            None => return Err(Error::key("requirement")),
        };
        let mut rule = Rule::new(new_id("r"), requirement);
        rule.kind = text_or(get(r, "kind"), "rule");
        rule.status = (if enforce { ACTIVE } else { GUIDANCE }).into();
        rule.scope = text_or(get(r, "scope"), "repo");
        rule.rationale = text_or(get(r, "rationale"), "");
        let imp = match get(r, "importance") {
            Some(v) => pyjson::py_float(v)?,
            None => 0.5,
        };
        rule.set_importance(imp.clamp(0.0, 1.0));
        if enforce {
            if let Some(chk) = get(r, "check") {
                rule.check = Some(to_spec(chk)?);
            }
            rule.cases = stored_cases(&list_of(get(r, "cases"))?);
        }
        rule.source = source.clone();
        rule.keywords = list_of(get(r, "keywords"))?
            .iter()
            .take(30)
            .map(py_str)
            .collect();
        let trig = get(r, "triggers").filter(|t| truthy(t));
        let mut triggers = Map::new();
        for k in ["paths", "commands"] {
            if let Some(v) = trig.and_then(|t| get(t, k)).filter(|v| truthy(v)) {
                let items: Vec<Value> = pyjson::py_list(v)?
                    .iter()
                    .map(|x| Value::String(py_str(x)))
                    .take(20)
                    .collect();
                triggers.insert(k.into(), Value::Array(items));
            }
        }
        rule.triggers = Value::Object(triggers);
        rule.expires_at = get(r, "expires_at").filter(|v| truthy(v)).map(py_str);
        rule.outcome = get(r, "outcome")
            .filter(|v| truthy(v))
            .map(|o| pytext::strip(&py_str(o)).to_string());
        if let Some(Value::Array(links)) = get(r, "links") {
            rule.links = links
                .iter()
                .filter_map(|l| {
                    Some(Link {
                        rel: pytext::strip(&py_str(get(l, "rel")?)).to_string(),
                        to: pytext::strip(&py_str(get(l, "to")?)).to_string(),
                    })
                })
                .collect();
        }
        if let Some(p) = problems_by_rule.get(&i) {
            result.problems.extend(p.iter().cloned());
            rule.tags.push("check-failed-validation".into());
        }
        new_rules.push(rule);
    }
    let target = get(proposal, "target_rule_id")
        .filter(|v| truthy(v))
        .map(py_str)
        .unwrap_or_default();
    let is_replace = result.decision == "revise" || result.decision == "supersede";
    if is_replace && !target.is_empty() && lib.get(&target).is_some() && !new_rules.is_empty() {
        let mut rest = new_rules.clone();
        let first = rest.remove(0);
        lib.supersede(&target, first)?;
        result.superseded.push(target);
        lib.extend(rest);
    } else {
        lib.extend(new_rules.clone());
    }
    result.added = new_rules;
    Ok(result)
}
