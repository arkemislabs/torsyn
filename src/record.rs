//! Record what the agent learned: validate a proposal, then save it (or explain exactly why not).
//!
//! Shared by the MCP tool `torsyn_record` and the `torsyn propose` CLI fallback. Never fails on bad
//! input: every problem comes back as text the agent can act on.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use fancy_regex::Regex;
use serde_json::{Map, Value};

use crate::compiler::{
    apply_proposal, case_summary, describe_check, fix_regex_controls, lint_warnings, to_spec,
    validate_proposal, wants_check,
};
use crate::error::Result;
use crate::library::{
    ensure_project_dir, find_project, home_dir, project_for_writing, validate_memory, Library,
    Rule, KINDS, PERSONAL, TORSYN_DIR,
};
use crate::memory::{rule_line, Memory, OVERLAP_MIN_MATCH};
use crate::pyjson::{self, get, py_str, repr, repr_str, truthy};
use crate::pypath;
use crate::pytext;
use crate::scale::lsh::{self, near_duplicates};
use crate::timeutil;

pub const DECISIONS: [&str; 2] = ["add", "supersede"];
pub const RELATED_K: usize = 3;
/// Two lessons this similar are flagged as possible duplicates: candidates come from the 3-shingle LSH,
/// confirmed by Jaccard over token sets.
pub const DUPLICATE_JACCARD: f64 = 0.9;
pub const CHECK_TOOLS: [&str; 4] = ["Bash", "Write", "Edit", "MultiEdit"];

fn relative_re() -> Option<&'static Regex> {
    static RX: std::sync::OnceLock<Option<Regex>> = std::sync::OnceLock::new();
    RX.get_or_init(|| Regex::new(r"(?i)^\s*([0-9]{1,4})\s*(d|days?|w|weeks?|m|months?)\s*$").ok())
        .as_ref()
}

/// '2027-01-31', an ISO time, or a span like '30d', '6w', '3 months' -> (UTC ISO time, error).
pub fn parse_until(value: Option<&Value>) -> (Option<String>, String) {
    let raw = pyjson::str_or_empty(value);
    let s = pytext::strip(&raw);
    if s.is_empty() {
        return (None, String::new());
    }
    let now = timeutil::drop_micros(timeutil::now());
    let caps = relative_re().and_then(|re| re.captures(s).ok().flatten());
    let end = match caps {
        Some(c) => {
            let n: i64 = c.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            let unit = c.get(2).map(|m| m.as_str().to_lowercase()).unwrap_or_default();
            let days = match unit.chars().next() {
                Some('w') => 7,
                Some('m') => 30,
                _ => 1,
            };
            now + chrono::Duration::days(n * days)
        }
        None => match timeutil::parse_time(s) {
            Some(t) => t,
            None => {
                return (
                    None,
                    format!(
                        "until must be a date like 2027-01-31 or a span like 30d, 6w, 3 months; not {}.",
                        repr_str(s)
                    ),
                )
            }
        },
    };
    if end <= now {
        return (
            None,
            format!("until {} is already in the past.", repr_str(s)),
        );
    }
    (Some(timeutil::isoformat(&end)), String::new())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    pub ok: bool,
    pub lines: Vec<String>,
    pub saved_ids: Vec<String>,
}

impl Outcome {
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
}

fn fail(lines: Vec<String>) -> Outcome {
    let mut out = lines;
    if let Some(first) = out.first_mut() {
        *first = format!("NOT SAVED: {first}");
    }
    Outcome {
        ok: false,
        lines: out,
        saved_ids: Vec::new(),
    }
}

fn fail1(line: String) -> Outcome {
    fail(vec![line])
}

/// Coerce the forgiving shapes agents send into one form. Returns (proposal, error).
pub fn normalize(proposal: &Value) -> std::result::Result<Value, String> {
    if !proposal.is_object() {
        return Err("the proposal must be an object with a \"rules\" list.".into());
    }
    let Value::Object(mut p) = fix_regex_controls(proposal) else {
        return Err("the proposal must be an object with a \"rules\" list.".into());
    };
    let mut rules = p.get("rules").cloned();
    if let Some(r @ Value::Object(_)) = &rules {
        rules = Some(Value::Array(vec![r.clone()]));
    }
    let rules_missing = matches!(rules, None | Some(Value::Null));
    if rules_missing && p.get("requirement").is_some_and(truthy) {
        // a single rule passed at the top level
        let skip = [
            "decision",
            "target_rule_id",
            "reason",
            "correction",
            "scope",
            "project_dir",
            "dry_run",
            "until",
        ];
        let one: Map<String, Value> = p
            .iter()
            .filter(|(k, _)| !skip.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        rules = Some(Value::Array(vec![Value::Object(one)]));
    }
    let mut rules = match rules {
        Some(Value::Array(a)) if !a.is_empty() => a,
        _ => return Err("no rules given. Pass \"rules\": [{\"requirement\": \"...\"}].".into()),
    };
    let default_decision = if p.get("target_rule_id").is_some_and(truthy) {
        "supersede"
    } else {
        "add"
    };
    let mut decision = match p.get("decision").filter(|d| truthy(d)) {
        Some(d) => py_str(d),
        None => default_decision.to_string(),
    }
    .to_lowercase();
    if matches!(decision.as_str(), "revise" | "replace" | "update") {
        decision = "supersede".into();
    }
    p.insert("decision".into(), Value::String(decision.clone()));
    if !DECISIONS.contains(&decision.as_str()) {
        return Err(format!(
            "decision must be \"add\" or \"supersede\", not {}.",
            repr_str(&decision)
        ));
    }
    let top_until = p.get("until").cloned();
    for (i, rv) in rules.iter_mut().enumerate() {
        let Value::Object(r) = rv else {
            return Err(format!(
                "rule {i} needs a \"requirement\" (the rule in the user's words)."
            ));
        };
        let req = pyjson::str_or_empty(r.get("requirement"));
        if pytext::strip(&req).is_empty() {
            return Err(format!(
                "rule {i} needs a \"requirement\" (the rule in the user's words)."
            ));
        }
        r.insert("requirement".into(), Value::String(pytext::squash_ws(&req)));
        let kind = match r.get("kind").filter(|k| truthy(k)) {
            Some(k) => py_str(k),
            None => "rule".into(),
        }
        .to_lowercase();
        if !KINDS.contains(&kind.as_str()) {
            return Err(format!(
                "rule {i}: kind must be \"rule\", \"fact\", \"decision\", \"attempt\" or \"concept\", not {}.",
                repr_str(&kind)
            ));
        }
        r.insert("kind".into(), Value::String(kind.clone()));
        let popped = r.shift_remove("until");
        let until_src = [popped.as_ref(), r.get("expires_at"), top_until.as_ref()]
            .into_iter()
            .flatten()
            .find(|v| truthy(v))
            .cloned();
        let (until, err) = parse_until(until_src.as_ref());
        if !err.is_empty() {
            return Err(format!("rule {i}: {err}"));
        }
        r.insert(
            "expires_at".into(),
            until.map(Value::String).unwrap_or(Value::Null),
        );
        let imp = match r.get("importance") {
            None => Ok(0.5),
            Some(v) => pyjson::py_float(v),
        };
        match imp {
            Ok(f) if !f.is_nan() => {
                r.insert("importance".into(), pyjson::float_value(f.clamp(0.0, 1.0)));
            }
            _ => {
                return Err(format!(
                    "rule {i}: importance must be a number from 0 to 1."
                ))
            }
        }
        if let Some(Value::String(s)) = r.get("keywords") {
            let one = Value::Array(vec![Value::String(s.clone())]);
            r.insert("keywords".into(), one);
        }
        if let Some(trig) = r.get_mut("triggers") {
            if !trig.is_null() {
                let Value::Object(t) = trig else {
                    return Err(format!(
                        "rule {i}: triggers must be {{\"paths\": [...], \"commands\": [...]}}."
                    ));
                };
                for k in ["paths", "commands"] {
                    if let Some(Value::String(s)) = t.get(k) {
                        let one = Value::Array(vec![Value::String(s.clone())]);
                        t.insert(k.into(), one);
                    }
                }
            }
        }
        match r.get("links") {
            None | Some(Value::Null) => {}
            Some(Value::Array(items)) => {
                if items
                    .iter()
                    .any(|l| l.get("rel").is_none() || l.get("to").is_none())
                {
                    return Err(format!("rule {i}: each link needs \"rel\" and \"to\"."));
                }
            }
            Some(_) => {
                return Err(format!(
                    "rule {i}: links must be a list of {{\"rel\", \"to\"}}."
                ))
            }
        }
        let chk = r.get("check").cloned();
        let empty_check = match &chk {
            None | Some(Value::Null) => true,
            Some(Value::Object(m)) => m.is_empty(),
            Some(Value::String(s)) => s.is_empty(),
            _ => false,
        };
        if empty_check {
            r.shift_remove("check");
            r.shift_remove("cases"); // cases without a check test nothing
        } else if !chk.as_ref().is_some_and(Value::is_object) {
            return Err(format!(
                "rule {i}: check must be an object (or left out for memory-only rules)."
            ));
        }
        if r.get("check").is_some_and(|c| !c.is_null()) && kind != "rule" {
            return Err(format!(
                "rule {i} is a {kind}; {kind}s are memory only. Drop its check, or make it kind \"rule\"."
            ));
        }
    }
    p.insert("rules".into(), Value::Array(rules));
    Ok(Value::Object(p))
}

/// The library new lessons go to, and a note saying where that is.
fn target(start: Option<&Path>, scope: &str) -> Result<(Option<Library>, String)> {
    if scope == PERSONAL {
        return Ok((
            Some(Library::personal()?),
            "your personal library (applies in every project)".into(),
        ));
    }
    let Some(proj) = project_for_writing(start) else {
        if scope == "project" {
            let shown = start.map(pypath::display).unwrap_or_else(|| "None".into());
            return Ok((
                None,
                format!(
                    "no project found at {shown} (no git repo or .torsyn folder). Pass project_dir, or scope \
                     \"personal\" for a lesson that applies everywhere."
                ),
            ));
        }
        return Ok((
            Some(Library::personal()?),
            "your personal library (not inside a project, so it applies everywhere)".into(),
        ));
    };
    ensure_project_dir(&proj)?;
    let where_ = format!(
        "the project library ({}, commit it to share)",
        pypath::as_posix(&proj.join(TORSYN_DIR).join("library.json"))
    );
    Ok((Some(Library::load(&proj)?), where_))
}

fn rules_of(p: &Value) -> Vec<Value> {
    match get(p, "rules") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    }
}

fn summary(i: usize, r: &Value) -> Result<String> {
    let mut text = if wants_check(r) {
        let spec = to_spec(get(r, "check").unwrap_or(&Value::Null))?;
        format!(
            "rule {i}: enforced, {}\n  {}",
            case_summary(r),
            describe_check(&spec)
        )
    } else {
        format!(
            "rule {i}: memory only ({})",
            py_str(get(r, "kind").unwrap_or(&Value::Null))
        )
    };
    if let Some(e) = get(r, "expires_at").filter(|e| truthy(e)) {
        text.push_str(&format!(
            "\n  applies until {}, then it is dropped by itself",
            pytext::take(&py_str(e), 10)
        ));
    }
    let trig = get(r, "triggers")
        .filter(|t| truthy(t))
        .cloned()
        .unwrap_or(Value::Object(Map::new()));
    let list = |k: &str| -> Vec<String> {
        match get(&trig, k).filter(|v| truthy(v)) {
            Some(v) => pyjson::py_list(v)
                .unwrap_or_default()
                .iter()
                .map(py_str)
                .collect(),
            None => Vec::new(),
        }
    };
    let mut where_: Vec<String> = list("paths").iter().map(|g| format!("files {g}")).collect();
    where_.extend(list("commands").iter().map(|c| format!("commands '{c}'")));
    if !where_.is_empty() {
        text.push_str(&format!(
            "\n  shown right before tool calls on: {}",
            where_.join(", ")
        ));
    }
    Ok(text)
}

/// Who is writing: the main agent (`torsyn_record`) or the librarian digesting a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Agent,
    Librarian { session: String },
}

/// Validate and save. `start` is the folder the agent works in; lessons go to that project's library,
/// or to the personal library (scope "personal", or when not inside a project).
pub fn record(start: Option<&Path>, proposal: &Value, dry_run: bool) -> Result<Outcome> {
    record_as(start, proposal, dry_run, Origin::Agent)
}

/// `record` for a given writer. The librarian's memories go to their own node files in the project,
/// every check in them is forced to warn, and the session and a verification time are kept in state
/// (through the same validated path as `torsyn_digest` with `apply`).
pub fn record_as(
    start: Option<&Path>,
    proposal: &Value,
    dry_run: bool,
    origin: Origin,
) -> Result<Outcome> {
    let p = match normalize(proposal) {
        Ok(p) => p,
        Err(e) => return Ok(fail1(e)),
    };
    if let Origin::Librarian { session } = origin {
        return record_librarian(start, &p, dry_run, &session);
    }
    let scope = pytext::strip(&pyjson::str_or_empty(get(&p, "scope")).to_lowercase()).to_string();
    if !matches!(scope.as_str(), "" | "project" | PERSONAL) {
        return Ok(fail1(format!(
            "scope must be \"project\" or \"personal\", not {}.",
            repr_str(&scope)
        )));
    }
    let view = Library::view(find_project(start).as_deref())?;
    let target_id = pytext::strip(&pyjson::str_or_empty(get(&p, "target_rule_id"))).to_string();
    let decision = get(&p, "decision")
        .and_then(Value::as_str)
        .unwrap_or("add")
        .to_string();
    let rules = rules_of(&p);
    if decision == "supersede" {
        if target_id.is_empty() {
            return Ok(fail1(
                "supersede needs \"target_rule_id\" (the id of the rule to replace).".into(),
            ));
        }
        if !view.get(&target_id).is_some_and(Rule::live) {
            return Ok(fail1(no_live_rule(&view, &repr_str(&target_id))));
        }
    } else {
        let mut live: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        for r in view.live() {
            live.insert(r.requirement.to_lowercase(), r.id.clone());
        }
        for r in &rules {
            let req = py_str(get(r, "requirement").unwrap_or(&Value::Null)).to_lowercase();
            if let Some(dup) = live.get(&req) {
                return Ok(fail1(format!(
                    "rule {dup} already says exactly this. Skip it, or pass decision \"supersede\" with \
                     target_rule_id \"{dup}\" to replace it."
                )));
            }
        }
    }

    let mut warnings: Vec<String> = Vec::new();
    for (i, r) in rules.iter().enumerate() {
        if wants_check(r) {
            warnings.extend(
                lint_warnings(r)
                    .into_iter()
                    .map(|w| format!("warning (rule {i}): {w}")),
            );
        }
    }
    let problems: BTreeMap<usize, Vec<String>> = validate_proposal(&p)?;
    if !problems.is_empty() {
        let mut lines = vec![
            "these checks fail their own cases. Fix the regex or the cases (never weaken the rule) and call again. \
             If no regex can judge the rule, leave out check and cases: it is kept as memory."
                .to_string(),
        ];
        for (i, probs) in &problems {
            let req = py_str(get(&rules[*i], "requirement").unwrap_or(&Value::Null));
            lines.push(format!("rule {i} ({req}):"));
            lines.extend(probs.iter().map(|x| format!("  - {x}")));
        }
        let mut out = fail(lines);
        out.lines.extend(warnings);
        return Ok(out);
    }

    if dry_run {
        let mut lines = vec!["DRY RUN OK (nothing saved):".to_string()];
        for (i, r) in rules.iter().enumerate() {
            lines.push(summary(i, r)?);
        }
        lines.extend(warnings);
        return Ok(Outcome {
            ok: true,
            lines,
            saved_ids: Vec::new(),
        });
    }
    let (lib, where_) = if decision == "supersede" {
        (
            Library::owner(find_project(start).as_deref(), &target_id)?,
            "the same library as the rule it replaces".to_string(),
        )
    } else {
        target(start, &scope)?
    };
    let Some(mut lib) = lib else {
        return Ok(fail1(where_));
    };
    let personal = pypath::path_eq(&lib.path, &home_dir().join("library.json"));
    let mut p = p;
    if let Some(Value::Array(rs)) = p.as_object_mut().and_then(|m| m.get_mut("rules")) {
        for r in rs.iter_mut() {
            if let Value::Object(m) = r {
                m.insert(
                    "scope".into(),
                    Value::String((if personal { PERSONAL } else { "repo" }).into()),
                );
            }
        }
    }
    let rules = rules_of(&p);
    let correction = match get(&p, "correction").filter(|c| truthy(c)) {
        Some(c) => py_str(c),
        None => py_str(get(&rules[0], "requirement").unwrap_or(&Value::Null)),
    };
    let res = apply_proposal(&p, &mut lib, &correction, &BTreeMap::new(), "agent")?;
    // every write is validated (outcomes, concept globs, links to live memories) before it is saved
    for (i, rule) in res.added.iter().enumerate() {
        if let Err(e) = validate_memory(&view, rule) {
            let e = e.strip_prefix(&format!("{}: ", rule.id)).unwrap_or(&e);
            return Ok(fail1(format!("rule {i}: {e}")));
        }
    }
    lib.save()?;
    let mut lines = vec![format!("SAVED to {where_}.")];
    for (i, (r, rule)) in rules.iter().zip(res.added.iter()).enumerate() {
        lines.push(format!("{}: {}", rule.id, rule.requirement));
        lines.push(format!("  {}", summary(i, r)?));
    }
    for old in &res.superseded {
        lines.push(format!("replaced {old}"));
    }
    if decision != "supersede" {
        lines.extend(related_note(start, &view, &res.added));
    }
    lines.extend(warnings);
    Ok(Outcome {
        ok: true,
        lines,
        saved_ids: res.added.iter().map(|r| r.id.clone()).collect(),
    })
}

fn record_librarian(
    start: Option<&Path>,
    p: &Value,
    dry_run: bool,
    session: &str,
) -> Result<Outcome> {
    let Some(root) = find_project(start) else {
        return Ok(fail1(
            "the librarian writes only inside a project (no .torsyn folder found).".into(),
        ));
    };
    let target = pytext::strip(&pyjson::str_or_empty(get(p, "target_rule_id"))).to_string();
    let supersede = get(p, "decision").and_then(Value::as_str) == Some("supersede");
    let quote = get(p, "correction").filter(|c| truthy(c)).cloned();
    let ops: Vec<Value> = rules_of(p)
        .into_iter()
        .enumerate()
        .map(|(i, mut r)| {
            if let (Some(q), Value::Object(m)) = (&quote, &mut r) {
                m.insert("quote".into(), q.clone());
            }
            if i == 0 && supersede {
                serde_json::json!({"op": "supersede", "id": target, "memory": r})
            } else {
                serde_json::json!({"op": "create", "memory": r})
            }
        })
        .collect();
    match crate::librarian::run(&root, session, &ops, dry_run) {
        Ok((text, saved_ids)) => Ok(Outcome {
            ok: true,
            lines: vec![text],
            saved_ids,
        }),
        Err(e) if e.kind == crate::librarian::INVALID => Ok(fail1(e.msg)),
        Err(e) => Err(e),
    }
}

fn no_live_rule(view: &Library, shown: &str) -> String {
    let ids: Vec<&str> = view
        .live()
        .into_iter()
        .take(20)
        .map(|r| r.id.as_str())
        .collect();
    let live = if ids.is_empty() {
        "none".to_string()
    } else {
        ids.join(", ")
    };
    format!("there is no live rule {shown}. Live ids: {live}.")
}

/// Lessons already saved that talk about the same thing. The agent judges whether one is now outdated
/// or contradicted; nothing is changed here.
pub fn related_note(start: Option<&Path>, view: &Library, added: &[Rule]) -> Vec<String> {
    let added_ids: HashSet<&str> = added.iter().map(|a| a.id.as_str()).collect();
    let before = Library {
        path: view.path.clone(),
        version: 0,
        rules: view
            .live()
            .into_iter()
            .filter(|r| !added_ids.contains(r.id.as_str()))
            .cloned()
            .collect(),
        readonly: true,
    };
    if before.rules.is_empty() {
        return Vec::new();
    }
    let mut dupes: Vec<String> = Vec::new();
    for rule in added {
        for (id, _) in near_duplicates(&before, &lsh::rule_text(rule), DUPLICATE_JACCARD) {
            let line = format!(
                "possible duplicate of {id}: {} is nearly word for word the same as {id}. If it adds nothing, call torsyn_retire on the new one (or on {id}).",
                rule.id
            );
            if !dupes.contains(&line) {
                dupes.push(line);
            }
        }
    }
    let mut mem = Memory::new(find_project(start).as_deref());
    let mut found: Vec<Rule> = Vec::new();
    for rule in added {
        let mut parts = vec![rule.requirement.clone()];
        parts.extend(rule.keywords.iter().cloned());
        parts.push(rule.rationale.clone());
        let query = parts.join(" ");
        for h in mem.recall(
            &before,
            &query,
            RELATED_K,
            None,
            &HashSet::new(),
            OVERLAP_MIN_MATCH,
        ) {
            if !found.iter().any(|f| f.id == h.rule.id) {
                found.push(h.rule);
            }
        }
    }
    if found.is_empty() {
        return dupes;
    }
    let new = &added[0].id;
    let mut lines = dupes;
    lines.push(
        "Already saved and about the same thing (you judge; nothing was changed):".to_string(),
    );
    lines.extend(found.iter().take(RELATED_K).map(rule_line));
    lines.push(format!(
        "If the new lesson replaces one, call torsyn_retire with its id and replaced_by \"{new}\". If they \
         disagree and you can't tell which is right, ask the user."
    ));
    lines
}

/// Turn a lesson off (kept for history). With replaced_by, it becomes an older version of that lesson.
pub fn retire(
    start: Option<&Path>,
    rule_id: &Value,
    reason: &str,
    replaced_by: &str,
) -> Result<Outcome> {
    let rid = pytext::strip(&py_str(rule_id)).to_string();
    let proj = find_project(start);
    let lib = Library::owner(proj.as_deref(), &rid)?;
    let view = Library::view(proj.as_deref())?;
    let rule = lib.as_ref().and_then(|l| l.get(&rid)).cloned();
    let Some(mut lib) = lib else {
        return Ok(fail1(no_live_rule(&view, &repr(rule_id))));
    };
    let Some(rule) = rule.filter(|r| r.live() || r.expired()) else {
        return Ok(fail1(no_live_rule(&view, &repr(rule_id))));
    };
    let newer = pytext::strip(replaced_by).to_string();
    if !newer.is_empty() && (newer == rid || !view.get(&newer).is_some_and(Rule::live)) {
        return Ok(fail1(format!(
            "replaced_by {} is not a live lesson (it must be the newer one).",
            repr_str(&newer)
        )));
    }
    lib.retire(
        &rule.id,
        reason,
        if newer.is_empty() {
            None
        } else {
            Some(newer.as_str())
        },
    )?;
    lib.save()?;
    let mut text = format!("RETIRED {}: {}", rule.id, rule.requirement);
    if !newer.is_empty() {
        text.push_str(&format!(" (now an older version of {newer})"));
    }
    Ok(Outcome {
        ok: true,
        lines: vec![text],
        saved_ids: vec![rule.id],
    })
}

/// The folder a CLI or tool call works in, as a path (None for an empty string).
pub fn start_path(s: &str) -> Option<PathBuf> {
    if s.is_empty() {
        None
    } else {
        Some(pypath::py_path(s))
    }
}
