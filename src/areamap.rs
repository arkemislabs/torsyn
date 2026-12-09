//! The area map: what session start shows when the flat lesson index does not fit `index_chars`.
//!
//! In order, never over the budget: enforced and personal rules in full lines (they matter everywhere),
//! one line per concept (an area of the code) ordered by the summed activation of the concept and its
//! memories, the lessons no concept holds by importance, then the newest open conflicts (at most three). A concept line counts
//! its lessons, failed (or partial) attempts and decisions; `torsyn_show <id>` lists them.
//!
//! A concept holds a memory when either links to the other, or when a concept glob matches one of the
//! memory's `triggers.paths` (or the two lists share an entry), as in `scale::ppr::graph`.

use std::collections::HashSet;

use crate::checks::{glob_candidates, normalize_path, path_matches_prepared};
use crate::library::{Library, Rule, PERSONAL};
use crate::memory::rule_line;
use crate::pyjson::py_str;
use crate::pytext;
use crate::scale::activation;
use crate::state::{Conflict, State};
use crate::timeutil;

/// The kinds the flat index, `torsyn_list` and the lesson counts leave out.
pub fn is_lesson(r: &Rule) -> bool {
    r.kind != "attempt" && r.kind != "concept"
}

/// A failed or partial attempt (worked attempts are history, never shown unasked).
pub fn is_failed_attempt(r: &Rule) -> bool {
    r.kind == "attempt" && matches!(r.outcome.as_deref(), Some("failed" | "partial"))
}

fn trigger_paths(r: &Rule) -> Vec<String> {
    r.trigger_list("paths")
        .iter()
        .map(py_str)
        .filter(|p| !p.trim().is_empty())
        .collect()
}

fn fold(s: &str) -> String {
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s.to_string()
    }
}

/// One concept with its globs prepared once.
pub struct Area<'a> {
    pub concept: &'a Rule,
    globs: Vec<String>,
    /// per glob: the text before its first wildcard (a path must contain it), and its candidates
    prepared: Vec<(String, Vec<String>)>,
}

impl<'a> Area<'a> {
    pub fn new(concept: &'a Rule) -> Area<'a> {
        let globs = trigger_paths(concept);
        let prepared = globs
            .iter()
            .map(|g| {
                let g = normalize_path(g);
                let lit = g.split(['*', '?', '[']).next().unwrap_or("");
                (fold(lit), glob_candidates(std::slice::from_ref(&g)))
            })
            .collect();
        Area {
            concept,
            globs,
            prepared,
        }
    }

    /// Every live concept with at least one glob.
    pub fn all(view: &'a Library) -> Vec<Area<'a>> {
        view.live()
            .into_iter()
            .filter(|r| r.kind == "concept")
            .map(Area::new)
            .filter(|a| !a.globs.is_empty())
            .collect()
    }

    /// Does a file path lie in this area?
    pub fn covers_path(&self, path: &str) -> bool {
        let p = normalize_path(path);
        let folded = fold(&p);
        self.prepared
            .iter()
            .any(|(lit, cands)| folded.contains(lit.as_str()) && path_matches_prepared(&p, cands))
    }

    /// Does this area hold the memory?
    pub fn holds(&self, r: &Rule) -> bool {
        if r.kind == "concept" || r.id == self.concept.id {
            return false;
        }
        r.links.iter().any(|l| l.to == self.concept.id)
            || self.concept.links.iter().any(|l| l.to == r.id)
            || trigger_paths(r)
                .iter()
                .any(|p| self.globs.contains(p) || self.covers_path(p))
    }

    /// `<name> (<first glob>): N lessons, M failed attempts, K decisions — torsyn_show <id>`
    pub fn line(&self, members: &[&Rule]) -> String {
        let lessons = members
            .iter()
            .filter(|r| r.kind == "rule" || r.kind == "fact")
            .count();
        let failed = members.iter().filter(|r| is_failed_attempt(r)).count();
        let decisions = members.iter().filter(|r| r.kind == "decision").count();
        format!(
            "{} ({}): {}, {}, {} — torsyn_show {}",
            concept_name(self.concept),
            self.globs.first().map(String::as_str).unwrap_or(""),
            plural(lessons, "lesson"),
            plural(failed, "failed attempt"),
            plural(decisions, "decision"),
            self.concept.id
        )
    }
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

/// The concept's name: its summary up to the first colon ("payments: Stripe webhooks" -> "payments").
fn concept_name(c: &Rule) -> String {
    let name = c.requirement.split(':').next().unwrap_or("").trim();
    let name = if name.is_empty() {
        c.requirement.trim()
    } else {
        name
    };
    if pytext::len(name) <= 60 {
        name.to_string()
    } else {
        format!("{}…", pytext::take(name, 59))
    }
}

/// "tried X: failed because Y"
pub fn attempt_line(r: &Rule) -> String {
    let outcome = r.outcome.as_deref().unwrap_or("failed");
    let why = pytext::take(r.rationale.trim(), 240);
    if why.is_empty() {
        format!("- tried {}: {outcome}", r.requirement)
    } else {
        format!("- tried {}: {outcome} because {why}", r.requirement)
    }
}

/// The line session start (and the map) shows for an open conflict.
pub fn conflict_line(c: &Conflict) -> String {
    format!(
        "Torsyn: open conflict between memories {}: {} Ask the user which holds.",
        c.ids.join(", "),
        c.note
    )
}

/// Most open conflicts session start shows.
pub const CONFLICTS_SHOWN: usize = 3;

/// The lines for the newest `CONFLICTS_SHOWN` open conflicts whose members are all live in `view`,
/// newest first (a conflict about a memory on another branch waits until it is back).
pub fn conflict_lines(view: &Library, st: &State) -> Vec<String> {
    st.conflicts
        .iter()
        .filter(|c| {
            c.ids
                .iter()
                .all(|id| view.get(id).is_some_and(|r| r.live()))
        })
        .rev()
        .take(CONFLICTS_SHOWN)
        .map(conflict_line)
        .collect()
}

/// Lines added under a budget: each costs its characters plus a newline.
struct Out {
    lines: Vec<String>,
    used: usize,
    budget: usize,
}

impl Out {
    /// Add the items that fit, `title` before the first of them; returns the indices added.
    fn section(&mut self, title: Option<&str>, items: &[String]) -> Vec<usize> {
        let mut kept = Vec::new();
        let mut titled = title.is_none();
        for (i, line) in items.iter().enumerate() {
            let head = if titled {
                0
            } else {
                title.map_or(0, |t| pytext::len(t) + 1)
            };
            let cost = pytext::len(line) + 1 + head;
            if self.used + cost > self.budget {
                continue;
            }
            if !titled {
                self.lines.push(title.unwrap_or("").to_string());
                titled = true;
            }
            self.lines.push(line.clone());
            self.used += cost;
            kept.push(i);
        }
        kept
    }
}

fn by_importance(a: &&Rule, b: &&Rule) -> std::cmp::Ordering {
    b.importance_f64()
        .total_cmp(&a.importance_f64())
        .then_with(|| a.created_at.cmp(&b.created_at))
        .then_with(|| a.id.cmp(&b.id))
}

/// The map, within `budget` characters (each line counts with its newline). Returns (lines, how many
/// lessons are neither listed nor counted on a listed concept line).
pub fn render(view: &Library, st: &State, budget: usize) -> (Vec<String>, usize) {
    let live = view.live();
    let areas = Area::all(view);
    let now = timeutil::now();
    let strength = |r: &Rule| activation::score(r, st, now).exp();
    // members of each area, and the summed activation (as strength) of the concept and its members
    let mut members: Vec<Vec<&Rule>> = vec![Vec::new(); areas.len()];
    let mut weight: Vec<f64> = areas.iter().map(|a| strength(a.concept)).collect();
    let mut in_area: HashSet<&str> = HashSet::new();
    for r in live.iter().copied().filter(|r| r.kind != "concept") {
        let mut s: Option<f64> = None;
        for (k, a) in areas.iter().enumerate() {
            if a.holds(r) {
                members[k].push(r);
                weight[k] += *s.get_or_insert_with(|| strength(r));
                in_area.insert(r.id.as_str());
            }
        }
    }
    let lessons: Vec<&Rule> = live.iter().copied().filter(|r| is_lesson(r)).collect();
    let mut out = Out {
        lines: Vec::new(),
        used: 0,
        budget,
    };
    let mut covered: HashSet<&str> = HashSet::new();
    // 1. enforced, then personal, in full lines
    let mut always: Vec<&Rule> = lessons.iter().copied().filter(|r| r.enforced()).collect();
    always.sort_by(by_importance);
    let mut personal: Vec<&Rule> = lessons
        .iter()
        .copied()
        .filter(|r| !r.enforced() && r.scope == PERSONAL)
        .collect();
    personal.sort_by(by_importance);
    always.extend(personal);
    let text: Vec<String> = always.iter().map(|r| rule_line(r)).collect();
    for i in out.section(Some("Always (enforced and personal):"), &text) {
        covered.insert(always[i].id.as_str());
    }
    // 2. one line per concept, most active first
    let mut order: Vec<usize> = (0..areas.len()).collect();
    order.sort_by(|a, b| {
        weight[*b]
            .total_cmp(&weight[*a])
            .then_with(|| areas[*a].concept.id.cmp(&areas[*b].concept.id))
    });
    let text: Vec<String> = order.iter().map(|k| areas[*k].line(&members[*k])).collect();
    for i in out.section(
        Some("Areas of the code (torsyn_show <id> lists an area's lessons, decisions and failed attempts):"),
        &text,
    ) {
        covered.extend(members[order[i]].iter().map(|r| r.id.as_str()));
    }
    // 3. lessons no concept holds, by importance
    let mut rest: Vec<&Rule> = lessons
        .iter()
        .copied()
        .filter(|r| !r.enforced() && r.scope != PERSONAL && !in_area.contains(r.id.as_str()))
        .collect();
    rest.sort_by(by_importance);
    let text: Vec<String> = rest.iter().map(|r| rule_line(r)).collect();
    for i in out.section(Some("Other lessons:"), &text) {
        covered.insert(rest[i].id.as_str());
    }
    // 4. open conflicts, the newest few
    let text = conflict_lines(view, st);
    out.section(None, &text);
    let omitted = lessons
        .iter()
        .filter(|r| !covered.contains(r.id.as_str()))
        .count();
    (out.lines, omitted)
}
