//! The librarian's writes: operations a model proposes after reading an episode, validated and written
//! by Rust as one batch (`torsyn_digest` with `apply`).
//!
//! Every op is checked first; if any is invalid nothing is written and the error lists each problem
//! with its op index. Memories the librarian creates live in their own node files, and any check in
//! them only warns. What changes often (verification times, verdicts, conflicts) goes to local state.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::compiler::{apply_proposal, validate_proposal};
use crate::error::{Error, Result};
use crate::library::{
    ensure_project_dir, node_path, now_iso, validate_memory, Library, Link, Rule,
};
use crate::memory::Memory;
use crate::pyjson::{py_str, truthy};
use crate::pytext;
use crate::record::normalize;
use crate::scale::activation::exempt;
use crate::scale::consolidate::{description_len, mdl_accept};
use crate::state::{Conflict, Store, Verdict};

/// The error kind of a batch that failed validation (nothing was written).
pub const INVALID: &str = "InvalidOps";
/// Most characters of a concept's one-line summary.
pub const CONCEPT_MAX: usize = 240;
pub const OPS: [&str; 7] = [
    "create",
    "same_as",
    "supersede",
    "link",
    "conflict",
    "verdict",
    "merge",
];

/// A state change, applied only once every op is valid.
enum Change {
    /// a memory the librarian wrote: its session and a verification time
    Made(String),
    Verified(String),
    Verdict(String, Verdict),
    Conflict(Vec<String>, String),
}

struct Batch {
    /// the project library (what gets saved)
    lib: Library,
    /// the project and personal memories, kept in step with `lib` (what ops are validated against)
    view: Library,
    dirty: bool,
    changes: Vec<Change>,
    created: Vec<String>,
    superseded: usize,
    merged: usize,
    linked: usize,
    confirmed: usize,
    verdicts: usize,
    conflicts: usize,
}

fn text_of(op: &Value, key: &str) -> String {
    match op.get(key) {
        Some(v) if truthy(v) => pytext::strip(&py_str(v)).to_string(),
        _ => String::new(),
    }
}

fn need(op: &Value, key: &str) -> std::result::Result<String, String> {
    let v = text_of(op, key);
    if v.is_empty() {
        Err(format!("needs \"{key}\"."))
    } else {
        Ok(v)
    }
}

fn links_of(v: Option<&Value>) -> std::result::Result<Vec<Link>, String> {
    let items = match v {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        Some(_) => return Err("links must be a list of {\"rel\", \"to\"}.".into()),
    };
    items
        .iter()
        .map(|l| match (l.get("rel"), l.get("to")) {
            (Some(rel), Some(to)) => Ok(Link {
                rel: pytext::strip(&py_str(rel)).to_string(),
                to: pytext::strip(&py_str(to)).to_string(),
            }),
            _ => Err("each link needs \"rel\" and \"to\".".to_string()),
        })
        .collect()
}

/// A new memory from the librarian's `memory` object, validated against `view`.
fn build(root: &Path, view: &Library, memory: Option<&Value>) -> std::result::Result<Rule, String> {
    let Some(Value::Object(m)) = memory else {
        return Err("needs \"memory\": {\"requirement\": ...}.".into());
    };
    let mut item = m.clone();
    // the librarian never writes a block check
    if let Some(Value::Object(c)) = item.get_mut("check") {
        c.insert("mode".into(), Value::String("warn".into()));
    }
    let p = normalize(&json!({"rules": [Value::Object(item)]}))
        .map_err(|e| e.strip_prefix("rule 0: ").unwrap_or(&e).to_string())?;
    let problems = validate_proposal(&p).map_err(|e| e.qualified())?;
    if let Some(probs) = problems.get(&0) {
        return Err(format!(
            "its check fails its own cases (fix the regex or the cases, or drop both): {}",
            probs.join("; ")
        ));
    }
    let quote = match m.get("quote").filter(|q| truthy(q)) {
        Some(q) => py_str(q),
        None => text_of(&p["rules"][0], "requirement"),
    };
    let mut scratch = Library::empty(PathBuf::new());
    let res = apply_proposal(&p, &mut scratch, &quote, &BTreeMap::new(), "librarian")
        .map_err(|e| e.qualified())?;
    let mut rule = res
        .added
        .into_iter()
        .next()
        .ok_or("nothing to save.".to_string())?;
    rule.mode = "warn".into();
    rule.scope = "repo".into();
    rule.outcome = m
        .get("outcome")
        .filter(|o| truthy(o))
        .map(|o| pytext::strip(&py_str(o)).to_string());
    rule.links = links_of(m.get("links"))?;
    rule.home = Some(node_path(root, &rule.id));
    if rule.kind == "concept" && pytext::len(&rule.requirement) > CONCEPT_MAX {
        return Err(format!(
            "a concept's requirement is a one-line summary of at most {CONCEPT_MAX} characters ({} given).",
            pytext::len(&rule.requirement)
        ));
    }
    let said = rule.requirement.to_lowercase();
    if let Some(dup) = view
        .live()
        .into_iter()
        .find(|r| r.requirement.to_lowercase() == said)
    {
        return Err(format!(
            "{} already says exactly this; use same_as with id \"{}\".",
            dup.id, dup.id
        ));
    }
    validate_memory(view, &rule)?;
    Ok(rule)
}

impl Batch {
    /// A live memory of this project's own library (the librarian changes nothing personal).
    fn project_live(&self, id: &str) -> std::result::Result<&Rule, String> {
        match self.lib.get(id) {
            Some(r) if r.live() => Ok(r),
            Some(_) => Err(format!(
                "{id} is not live (superseded, retired or expired)."
            )),
            None if self.view.get(id).is_some() => Err(format!(
                "{id} is a personal lesson; the librarian changes only this project's memory."
            )),
            None => Err(format!("there is no memory {id}.")),
        }
    }

    fn known(&self, id: &str) -> std::result::Result<(), String> {
        if self.view.get(id).is_some() {
            Ok(())
        } else {
            Err(format!("there is no memory {id}."))
        }
    }

    fn step(&mut self, root: &Path, op: &Value) -> std::result::Result<(), String> {
        match text_of(op, "op").as_str() {
            "create" => {
                let rule = build(root, &self.view, op.get("memory"))?;
                self.changes.push(Change::Made(rule.id.clone()));
                self.created.push(rule.id.clone());
                self.view.add(rule.clone());
                self.lib.add(rule);
                self.dirty = true;
            }
            "same_as" => {
                let id = need(op, "id")?;
                match self.view.get(&id) {
                    Some(r) if r.live() => {}
                    Some(_) => return Err(format!("{id} is not live.")),
                    None => return Err(format!("there is no memory {id}.")),
                }
                self.changes.push(Change::Verified(id));
                self.confirmed += 1;
            }
            "supersede" => {
                let id = need(op, "id")?;
                self.project_live(&id)?;
                let rule = build(root, &self.view, op.get("memory"))?;
                if rule.links.iter().any(|l| l.to == id) {
                    return Err(format!(
                        "the new memory cannot link to {id}, which it replaces."
                    ));
                }
                self.changes.push(Change::Made(rule.id.clone()));
                self.created.push(rule.id.clone());
                self.view
                    .supersede(&id, rule.clone())
                    .map_err(|e| e.qualified())?;
                self.lib.supersede(&id, rule).map_err(|e| e.qualified())?;
                self.superseded += 1;
                self.dirty = true;
            }
            "link" => {
                let from = need(op, "from")?;
                let link = Link {
                    rel: need(op, "rel")?,
                    to: need(op, "to")?,
                };
                let rule = self.project_live(&from)?;
                if rule.links.contains(&link) {
                    return Ok(()); // already there
                }
                let mut probe = rule.clone();
                probe.links = vec![link.clone()];
                validate_memory(&self.view, &probe)?;
                for lib in [&mut self.lib, &mut self.view] {
                    lib.revise(&from, |r| r.links.push(link.clone()))
                        .map_err(|e| e.qualified())?;
                }
                self.linked += 1;
                self.dirty = true;
            }
            "conflict" => {
                let ids: Vec<String> = match op.get("ids") {
                    Some(Value::Array(a)) if !a.is_empty() => a
                        .iter()
                        .map(|v| pytext::strip(&py_str(v)).to_string())
                        .collect(),
                    _ => return Err("needs \"ids\": the memories that disagree.".into()),
                };
                for id in &ids {
                    self.known(id)?;
                }
                let note = need(op, "note")?;
                self.changes.push(Change::Conflict(ids, note));
                self.conflicts += 1;
            }
            "verdict" => {
                let id = need(op, "id")?;
                self.known(&id)?;
                let v = match text_of(op, "verdict").to_lowercase().as_str() {
                    "helped" => Verdict::Helped,
                    "ignored" => Verdict::Ignored,
                    "wrong" => Verdict::Wrong,
                    other => {
                        return Err(format!(
                            "verdict must be helped, ignored or wrong, not {other:?}."
                        ))
                    }
                };
                self.changes.push(Change::Verdict(id, v));
                self.verdicts += 1;
            }
            "merge" => {
                let ids: Vec<String> = match op.get("ids") {
                    Some(Value::Array(a)) => a
                        .iter()
                        .map(|v| pytext::strip(&py_str(v)).to_string())
                        .collect(),
                    _ => Vec::new(),
                };
                let mut distinct = ids.clone();
                distinct.sort();
                distinct.dedup();
                if distinct.len() < 2 || distinct.len() != ids.len() {
                    return Err("needs \"ids\": two or more different memories to merge.".into());
                }
                let mut members = Vec::new();
                for id in &ids {
                    let r = self.project_live(id)?;
                    if exempt(r) {
                        return Err(format!(
                            "{id} is exempt from consolidation (an enforced rule, a personal lesson, importance 0.9 or more, or a concept)."
                        ));
                    }
                    members.push(r.clone());
                }
                let Some(Value::Object(memory)) = op.get("memory") else {
                    return Err("needs \"memory\": {\"requirement\": ...}.".into());
                };
                let mut memory = memory.clone();
                let mut links = match memory.get("links") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(a)) => a.clone(),
                    Some(_) => return Err("links must be a list of {\"rel\", \"to\"}.".into()),
                };
                links.extend(
                    ids.iter()
                        .map(|id| json!({"rel": "derived_from", "to": id})),
                );
                memory.insert("links".into(), Value::Array(links));
                let rule = build(root, &self.view, Some(&Value::Object(memory)))?;
                let refs: Vec<&Rule> = members.iter().collect();
                if !mdl_accept(&rule, &refs) {
                    return Err(format!(
                        "the merged memory ({} characters) is not shorter than its {} members together ({}); merge only when one general memory says it in less.",
                        description_len(&rule),
                        members.len(),
                        members.iter().map(description_len).sum::<usize>()
                    ));
                }
                let new_id = rule.id.clone();
                self.changes.push(Change::Made(new_id.clone()));
                self.created.push(new_id.clone());
                for lib in [&mut self.lib, &mut self.view] {
                    lib.add(rule.clone());
                    for id in &ids {
                        lib.retire(id, "", Some(&new_id))
                            .map_err(|e| e.qualified())?;
                    }
                }
                self.merged += 1;
                self.dirty = true;
            }
            "" => return Err(format!("needs \"op\": one of {}.", OPS.join(", "))),
            other => {
                return Err(format!(
                    "unknown op {other:?}; use one of {}.",
                    OPS.join(", ")
                ))
            }
        }
        Ok(())
    }

    fn summary(&self, dry_run: bool) -> String {
        let n =
            |k: usize, one: &str, many: &str| format!("{k} {}", if k == 1 { one } else { many });
        let mut parts = Vec::new();
        let made = self.created.len() - self.superseded - self.merged;
        if made > 0 {
            parts.push(format!("{made} created"));
        }
        if self.merged > 0 {
            parts.push(format!("{} merged", self.merged));
        }
        if self.superseded > 0 {
            parts.push(format!("{} superseded", self.superseded));
        }
        if self.linked > 0 {
            parts.push(format!("{} linked", self.linked));
        }
        if self.confirmed > 0 {
            parts.push(format!("{} confirmed", self.confirmed));
        }
        if self.verdicts > 0 {
            parts.push(n(self.verdicts, "verdict", "verdicts"));
        }
        if self.conflicts > 0 {
            parts.push(n(self.conflicts, "conflict", "conflicts"));
        }
        let head = if dry_run {
            "Valid (nothing written)"
        } else {
            "Applied"
        };
        let mut line = if parts.is_empty() {
            format!("{head}: nothing to do")
        } else {
            format!("{head}: {}", parts.join(", "))
        };
        if !self.created.is_empty() && !dry_run {
            line.push_str(&format!(" (new: {})", self.created.join(", ")));
        }
        line.push('.');
        line
    }
}

/// Validate every op, then write them all: the node files and library in one save, the state in one
/// update. Returns a one-line count; an invalid batch is an error listing each problem by op index.
pub fn apply(root: &Path, session: &str, ops: &[Value]) -> Result<String> {
    run(root, session, ops, false).map(|(text, _)| text)
}

/// `apply`, or only the validation with `dry_run`. Also returns the ids of the new memories.
pub(crate) fn run(
    root: &Path,
    session: &str,
    ops: &[Value],
    dry_run: bool,
) -> Result<(String, Vec<String>)> {
    let mut b = Batch {
        lib: Library::load(root)?,
        view: Library::view(Some(root))?,
        dirty: false,
        changes: Vec::new(),
        created: Vec::new(),
        superseded: 0,
        merged: 0,
        linked: 0,
        confirmed: 0,
        verdicts: 0,
        conflicts: 0,
    };
    let mut problems = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        if let Err(e) = b.step(root, op) {
            let name = text_of(op, "op");
            let name = if name.is_empty() { "?".into() } else { name };
            problems.push(format!("op {i} ({name}): {e}"));
        }
    }
    if !problems.is_empty() {
        return Err(Error::new(
            INVALID,
            format!(
                "NOT APPLIED (nothing was written):\n{}",
                problems.join("\n")
            ),
        ));
    }
    let text = b.summary(dry_run);
    if dry_run {
        return Ok((text, Vec::new()));
    }
    if b.dirty {
        ensure_project_dir(root)?;
        b.lib.save()?;
    }
    if !b.changes.is_empty() {
        let at = now_iso();
        let changes = std::mem::take(&mut b.changes);
        Store::new(&Memory::new(Some(root)).dir).update(|s| {
            for c in changes {
                match c {
                    Change::Made(id) => {
                        s.origin.insert(id.clone(), session.to_string());
                        s.verified.insert(id, at.clone());
                    }
                    Change::Verified(id) => {
                        s.verified.insert(id, at.clone());
                    }
                    Change::Verdict(id, v) => s.verdict(&id, v),
                    Change::Conflict(ids, note) => s.conflicts.push(Conflict {
                        ids,
                        note,
                        at: at.clone(),
                    }),
                }
            }
        })?;
    }
    Ok((text, b.created))
}
